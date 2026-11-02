use agent_browser_media::{AUDIO_QUANTUM_FRAMES, NativeAudioGraph};
use rquickjs::{Array, Ctx, Exception, Function, Object, Result, TypedArray};

pub(super) fn biquad_coefficients(
    ctx: Ctx,
    kind: String,
    rate: f64,
    frequency: f32,
    detune: f32,
    q: f32,
    gain: f32,
) -> Result<Vec<f64>> {
    let kind: agent_browser_media::BiquadType = kind
        .parse()
        .map_err(|e: String| Exception::throw_message(&ctx, &e))?;
    Ok(kind
        .coefficients(rate, [frequency, detune, q, gain])
        .to_vec())
}

fn automation(
    ctx: &Ctx,
    param: &mut agent_browser_media::AudioValue,
    events: Array,
    remaining: &mut usize,
) -> Result<()> {
    use agent_browser_media::audio_graph::{Automation, MAX_AUTOMATION_EVENTS};
    if events.len() > MAX_AUTOMATION_EVENTS {
        return Err(Exception::throw_message(
            ctx,
            "Audio automation event limit exceeded",
        ));
    }
    // Allow for the native event vector's spare capacity.
    *remaining = remaining
        .checked_sub((1 + events.len()) * 64)
        .ok_or_else(|| {
            Exception::throw_message(ctx, "Offline automation exceeds page memory budget")
        })?;
    for event in events.iter::<Array>() {
        let e = event?;
        let kind = match e.get::<Option<u8>>(2)? {
            None | Some(0) => Automation::Step,
            Some(1) => Automation::Linear,
            Some(2) => Automation::Exponential,
            _ => return Err(Exception::throw_message(ctx, "Invalid automation event")),
        };
        param
            .schedule(e.get(1)?, e.get(0)?, kind)
            .map_err(|e| Exception::throw_message(ctx, &e))?;
    }
    Ok(())
}

fn pitch_automation(
    ctx: &Ctx,
    params: Array,
    remaining: &mut usize,
) -> Result<[agent_browser_media::AudioValue; 2]> {
    if params.len() != 2 {
        return Err(Exception::throw_message(
            ctx,
            "Expected rate and detune parameters",
        ));
    }
    let read = |index, remaining: &mut usize| -> Result<_> {
        let p: Object = params.get(index)?;
        let mut v =
            agent_browser_media::AudioValue::new(p.get("value")?, f32::MIN.into(), f32::MAX.into());
        automation(ctx, &mut v, p.get("events")?, remaining)?;
        Ok(v)
    };
    Ok([read(0, remaining)?, read(1, remaining)?])
}

pub(super) fn render<'js>(
    ctx: Ctx<'js>,
    rate: u32,
    frames: u32,
    nodes: Array<'js>,
    write: Function<'js>,
    on_end: Function<'js>,
) -> Result<()> {
    let error = |msg: String| Exception::throw_message(&ctx, &msg);
    let mut ids = Vec::new();
    // Bound the graph's native PCM copies by this QuickJS runtime's heap limit.
    let mut usage = std::mem::MaybeUninit::uninit();
    let mut remaining = unsafe {
        rquickjs::qjs::JS_ComputeMemoryUsage(
            rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr()),
            usage.as_mut_ptr(),
        );
        usage.assume_init().malloc_limit as usize
    };
    // Charge the largest supported planar quantum per node, including the
    // channel vectors. Source and impulse storage are charged separately.
    let block_bytes = 32 * (AUDIO_QUANTUM_FRAMES * size_of::<f32>() + size_of::<Vec<f32>>());
    remaining = nodes
        .len()
        .checked_mul(block_bytes)
        .and_then(|cost| remaining.checked_sub(cost))
        .ok_or_else(|| error("Offline audio graph exceeds page memory budget".into()))?;
    let mut graph = NativeAudioGraph::with_node_limit(rate, nodes.len()).map_err(error)?;
    for item in nodes.iter::<Object>() {
        let item = item?;
        let kind: String = item.get("kind")?;
        let mut pcm: Vec<Vec<f32>> = Vec::new();
        if matches!(
            kind.as_str(),
            "buffer" | "convolver" | "periodic" | "shaper"
        ) {
            let channels: Array = item.get("channels")?;
            if channels.len() > if kind == "buffer" { 32 } else { 4 } {
                return Err(error("Unsupported offline channel count".into()));
            }
            for view in channels.iter::<TypedArray<f32>>() {
                let view = view?;
                let backing = view.arraybuffer()?;
                // Shared stores could be written from another runtime during the copy.
                if !unsafe { rquickjs::qjs::JS_IsArrayBuffer(backing.as_value().as_raw()) } {
                    return Err(error("Expected unshared audio samples".into()));
                }
                // No JS is called while this view is borrowed.
                let bytes = unsafe { view.as_bytes() }
                    .ok_or_else(|| error("Detached audio channel".into()))?;
                remaining = remaining
                    .checked_sub(bytes.len())
                    .ok_or_else(|| error("Offline graph exceeds page PCM budget".into()))?;
                pcm.push(
                    bytes
                        .chunks_exact(4)
                        .map(|b| f32::from_ne_bytes(b.try_into().unwrap()))
                        .collect(),
                );
            }
        }
        let id = match kind.as_str() {
            "buffer" => {
                let id = graph.create_buffer_source().map_err(error)?;
                if !pcm.is_empty() {
                    graph
                        .set_buffer(id, pcm, item.get("rate")?)
                        .map_err(error)?;
                }
                let region = if item.get("loop")? {
                    Some((item.get("loopStart")?, item.get("loopEnd")?))
                } else {
                    None
                };
                let when = item.get("when")?;
                let offset = item.get("offset")?;
                let duration = item.get("duration")?;
                if let Some(pitch) = item.get::<_, Option<Array>>("pitch")? {
                    let params = pitch_automation(&ctx, pitch, &mut remaining)?;
                    remaining = remaining
                        .checked_sub((frames as usize).div_ceil(AUDIO_QUANTUM_FRAMES) * 48)
                        .ok_or_else(|| {
                            error("Offline buffer rate timeline exceeds page budget".into())
                        })?;
                    graph
                        .start_ramped_buffer(id, when, offset, duration, params, region, frames)
                        .map_err(error)?;
                } else {
                    let timeline: Array = item.get("rates")?;
                    if timeline.len() > agent_browser_media::audio_graph::MAX_AUTOMATION_EVENTS {
                        return Err(error("Audio automation event limit exceeded".into()));
                    }
                    let mut rates = Vec::with_capacity(timeline.len());
                    for event in timeline.iter::<Array>() {
                        let event = event?;
                        rates.push((event.get(0)?, event.get(1)?));
                    }
                    graph
                        .start_buffer(id, when, offset, duration, &rates, region)
                        .map_err(error)?;
                }
                graph.stop(id, item.get("stop")?).map_err(error)?;
                id
            }
            "oscillator" | "periodic" | "constant" | "delay" | "gain" | "stereoPanner" => {
                let id = match kind.as_str() {
                    "delay" => graph.create_delay(item.get("maximum")?),
                    "gain" => graph.create_gain(),
                    "stereoPanner" => graph.create_stereo_panner(),
                    "oscillator" => graph.create_oscillator(),
                    "periodic" => {
                        let [real, imag] = <[_; 2]>::try_from(pcm)
                            .map_err(|_| error("Expected two coefficient sequences".into()))?;
                        remaining = agent_browser_media::periodic_wave_workspace_bytes(real.len())
                            .and_then(|n| remaining.checked_sub(n))
                            .ok_or_else(|| {
                                error("Offline periodic wave exceeds page memory budget".into())
                            })?;
                        graph.create_periodic_oscillator(real, imag, item.get("normalize")?)
                    }
                    _ => graph.create_constant_source(item.get("value")?),
                }
                .map_err(error)?;
                if matches!(kind.as_str(), "delay" | "gain" | "stereoPanner") {
                    graph
                        .parameter_mut(id)
                        .map_err(error)?
                        .schedule(
                            item.get("value")?,
                            0.,
                            agent_browser_media::audio_graph::Automation::Step,
                        )
                        .map_err(error)?;
                }
                if let Some(pitch) = item.get::<_, Option<Array>>("pitch")? {
                    let params = pitch_automation(&ctx, pitch, &mut remaining)?;
                    graph.set_oscillator_pitch(id, params).map_err(error)?;
                } else {
                    let param = graph.parameter_mut(id).map_err(error)?;
                    automation(&ctx, param, item.get("events")?, &mut remaining)?;
                }
                if matches!(kind.as_str(), "constant" | "oscillator" | "periodic")
                    && let Some(when) = item.get::<_, Option<f64>>("when")?
                {
                    graph.start(id, when, 0., None).map_err(error)?;
                    graph.stop(id, item.get("stop")?).map_err(error)?;
                }
                id
            }
            "convolver" => {
                if let Some(first) = pcm.first() {
                    remaining =
                        agent_browser_media::convolution_workspace_bytes(pcm.len(), first.len())
                            .and_then(|n| remaining.checked_sub(n))
                            .ok_or_else(|| {
                                error("Offline graph exceeds convolution budget".into())
                            })?;
                }
                graph
                    .create_convolver(pcm, item.get("normalize")?, false)
                    .map_err(error)?
            }
            "merger" | "splitter" => graph
                .create_channel_router(
                    if kind == "merger" {
                        agent_browser_media::AudioNodeKind::ChannelMerger
                    } else {
                        agent_browser_media::AudioNodeKind::ChannelSplitter
                    },
                    item.get("ports")?,
                    item.get("discrete")?,
                )
                .map_err(error)?,
            "biquad" => {
                let kind: String = item.get("type")?;
                let id = graph
                    .create_biquad_filter(kind.parse().map_err(error)?)
                    .map_err(error)?;
                let params: Array = item.get("params")?;
                if params.len() != 4 {
                    return Err(error("Expected four biquad parameters".into()));
                }
                let cost = 32 * size_of::<[f64; 4]>() + 4 * AUDIO_QUANTUM_FRAMES * size_of::<f32>();
                for (index, param) in params.iter::<Object>().enumerate() {
                    let param = param?;
                    let dest = graph.biquad_parameter(id, index).map_err(error)?;
                    dest.set(param.get("value")?, 0.).map_err(error)?;
                    automation(&ctx, dest, param.get("events")?, &mut remaining)?;
                }
                remaining = remaining
                    .checked_sub(cost)
                    .ok_or_else(|| error("Offline biquad exceeds page memory budget".into()))?;
                id
            }
            "iir" => {
                let coeff = |key| -> Result<Vec<f64>> {
                    let values: Array = item.get(key)?;
                    if !(1..=20).contains(&values.len()) {
                        return Err(error("Expected 1 to 20 IIR coefficients".into()));
                    }
                    values.iter().collect()
                };
                let b = coeff("feedforward")?;
                let a = coeff("feedback")?;
                let taps = b.len().max(a.len());
                remaining = remaining
                    .checked_sub(
                        32 * (size_of::<Vec<f64>>() + taps * size_of::<f64>())
                            + taps * size_of::<(f64, f64)>(),
                    )
                    .ok_or_else(|| error("Offline IIR filter exceeds page memory budget".into()))?;
                graph.create_iir_filter(&b, &a).map_err(error)?
            }
            "shaper" => {
                if pcm.len() > 1 {
                    return Err(error("Expected one shaping curve".into()));
                }
                let factor = item.get("factor")?;
                if !pcm.is_empty() {
                    remaining = agent_browser_media::wave_shaper_workspace_bytes(factor)
                        .and_then(|cost| remaining.checked_sub(cost))
                        .ok_or_else(|| {
                            error("Offline oversampling exceeds page memory budget".into())
                        })?;
                }
                graph.create_wave_shaper(pcm.pop(), factor).map_err(error)?
            }
            "destination" => graph.create_destination().map_err(error)?,
            _ => return Err(error("Unsupported offline audio node".into())),
        };
        if matches!(
            kind.as_str(),
            "delay"
                | "gain"
                | "stereoPanner"
                | "convolver"
                | "biquad"
                | "iir"
                | "shaper"
                | "destination"
        ) {
            graph
                .set_input_channels(id, item.get("count")?, item.get("discrete")?)
                .map_err(error)?;
        }
        if let Some(limit) = item.get::<_, Option<u8>>("limit")? {
            graph.limit_input_channels(id, limit).map_err(error)?;
        }
        let inputs: Array = item.get("inputs")?;
        for edge in inputs.iter::<Array>() {
            let edge = edge?;
            let source: usize = edge.get(0)?;
            let source = ids
                .get(source)
                .ok_or_else(|| error("Invalid offline audio connection".into()))?;
            let input = edge.get(1)?;
            let output = edge.get(2)?;
            if kind == "biquad" && input > 0 {
                graph.connect_biquad_parameter(*source, output, id, input - 1)
            } else if kind == "constant"
                || (matches!(kind.as_str(), "delay" | "gain" | "stereoPanner") && input == 1)
            {
                graph.connect_param_output(*source, output, id)
            } else {
                graph.connect_ports(*source, output, id, input)
            }
            .map_err(error)?;
        }
        if kind == "delay" {
            remaining = graph
                .delay_history_bytes(id, frames as usize)
                .and_then(|bytes| remaining.checked_sub(bytes))
                .ok_or_else(|| error("Offline delay exceeds page memory budget".into()))?;
        }
        ids.push(id);
    }
    let dest = *ids
        .last()
        .ok_or_else(|| error("Missing offline destination".into()))?;
    let end = f64::from(frames) / f64::from(rate);
    let mut ended: Vec<_> = ids
        .iter()
        .enumerate()
        .filter_map(|(index, id)| {
            graph
                .source_end_time(*id)
                .filter(|time| *time <= end)
                .map(|time| (index, time))
        })
        .collect();
    ended.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut ended = ended.into_iter().peekable();
    for (frame, block) in (0..frames as usize)
        .step_by(AUDIO_QUANTUM_FRAMES)
        .zip(graph.render_channels(dest))
    {
        let pcm = block.map_err(error)?;
        let mut args = rquickjs::function::Args::new(ctx.clone(), 1 + pcm.len());
        args.push_arg(frame)?;
        for channel in pcm {
            args.push_arg(TypedArray::new(ctx.clone(), channel)?)?;
        }
        write.call_arg::<()>(args)?;
        let next_frame = (frame + AUDIO_QUANTUM_FRAMES).min(frames as usize);
        while let Some((index, _)) =
            ended.next_if(|(_, time)| *time <= next_frame as f64 / f64::from(rate))
        {
            on_end.call::<_, ()>((index, next_frame))?;
        }
    }
    Ok(())
}
