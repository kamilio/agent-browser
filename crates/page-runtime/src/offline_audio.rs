use agent_browser_media::{AUDIO_QUANTUM_FRAMES, NativeAudioGraph};
use rquickjs::{Array, Ctx, Exception, Function, Object, Result, TypedArray};

pub(super) fn render<'js>(
    ctx: Ctx<'js>,
    rate: u32,
    frames: u32,
    nodes: Array<'js>,
    write: Function<'js>,
) -> Result<Vec<usize>> {
    let error = |msg: String| Exception::throw_message(&ctx, &msg);
    let mut graph = NativeAudioGraph::new(rate).map_err(error)?;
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
    for item in nodes.iter::<Object>() {
        let item = item?;
        let kind: String = item.get("kind")?;
        let id = match kind.as_str() {
            "buffer" => {
                let id = graph.create_buffer_source().map_err(error)?;
                let channels: Array = item.get("channels")?;
                if channels.len() > 2 {
                    return Err(error(
                        "Offline graph supports at most two source channels".into(),
                    ));
                }
                if !channels.is_empty() {
                    let mut pcm = Vec::new();
                    for view in channels.iter::<TypedArray<f32>>() {
                        let view = view?;
                        let backing = view.arraybuffer()?;
                        // Shared stores could be written from another runtime during the copy.
                        if !unsafe { rquickjs::qjs::JS_IsArrayBuffer(backing.as_value().as_raw()) }
                        {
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
                    graph
                        .set_buffer(id, pcm, item.get("rate")?)
                        .map_err(error)?;
                }
                let timeline: Array = item.get("rates")?;
                if timeline.len() > agent_browser_media::audio_graph::MAX_AUTOMATION_EVENTS {
                    return Err(error("Audio automation event limit exceeded".into()));
                }
                let mut rates = Vec::with_capacity(timeline.len());
                for event in timeline.iter::<Array>() {
                    let event = event?;
                    rates.push((event.get(0)?, event.get(1)?));
                }
                let region = if item.get("loop")? {
                    Some((item.get("loopStart")?, item.get("loopEnd")?))
                } else {
                    None
                };
                graph
                    .start_buffer(
                        id,
                        item.get("when")?,
                        item.get("offset")?,
                        item.get("duration")?,
                        &rates,
                        region,
                    )
                    .map_err(error)?;
                graph.stop(id, item.get("stop")?).map_err(error)?;
                id
            }
            "merger" => graph.create_channel_merger().map_err(error)?,
            "destination" => graph.create_destination().map_err(error)?,
            _ => return Err(error("Unsupported offline audio node".into())),
        };
        let inputs: Array = item.get("inputs")?;
        for edge in inputs.iter::<Array>() {
            let edge = edge?;
            let source: usize = edge.get(0)?;
            let source = ids
                .get(source)
                .ok_or_else(|| error("Invalid offline audio connection".into()))?;
            graph
                .connect_input(*source, id, edge.get(1)?)
                .map_err(error)?;
        }
        ids.push(id);
    }
    let dest = *ids
        .last()
        .ok_or_else(|| error("Missing offline destination".into()))?;
    for frame in (0..frames as usize).step_by(AUDIO_QUANTUM_FRAMES) {
        let [left, right] = graph.render_quantum(dest, frame).map_err(error)?;
        write.call::<_, ()>((
            frame,
            TypedArray::new(ctx.clone(), left)?,
            TypedArray::new(ctx.clone(), right)?,
        ))?;
    }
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
    Ok(ended.into_iter().map(|(index, _)| index).collect())
}
