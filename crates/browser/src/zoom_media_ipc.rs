//! Media timers must not wait for a disk journal. Linux's shared-memory
//! filesystem holds the private browser/publisher handoff until browser exit.
use std::path::PathBuf;
use std::sync::OnceLock;

static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
static PUBLISHER: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn configure_publisher(command: &mut std::process::Command) {
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    {
        use std::os::unix::process::CommandExt;
        // Only the child changes scheduler attributes. Its Bun workers inherit
        // the slice; the browser and caller keep their scheduling configuration.
        unsafe {
            command.pre_exec(|| {
                scheduling::short_slice();
                Ok(())
            });
        }
    }
    let _ = command;
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod scheduling {
    use std::ffi::c_long;

    #[repr(C)]
    #[derive(Default, Debug, PartialEq)]
    struct Attributes {
        size: u32,
        policy: u32,
        flags: u64,
        nice: i32,
        priority: u32,
        runtime: u64,
        deadline: u64,
        period: u64,
        util_min: u32,
        util_max: u32,
    }

    #[cfg(target_arch = "x86_64")]
    const SET: c_long = 314;
    #[cfg(target_arch = "aarch64")]
    const SET: c_long = 274;
    unsafe extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }

    fn current() -> Option<Attributes> {
        let mut attr = Attributes::default();
        let size = std::mem::size_of::<Attributes>() as u32;
        // sched_getattr follows sched_setattr on both supported architectures.
        let result = unsafe { syscall(SET + 1, 0_i32, &mut attr, size, 0_u32) };
        (result == 0).then_some(attr)
    }

    pub(super) fn short_slice() {
        let Some(mut attr) = current() else { return };
        // Linux 6.12+ accepts a custom EEVDF slice for SCHED_OTHER. A short
        // deadline helps sleeping media workers resume among CPU-bound tasks;
        // it does not increase their CPU weight, nice level or policy. Older
        // kernels and restricted hosts retain their existing scheduler setup.
        if attr.policy == 0 && attr.runtime > 1_000_000 {
            attr.size = std::mem::size_of::<Attributes>() as u32;
            attr.runtime = 1_000_000;
            unsafe { syscall(SET, 0_i32, &attr, 0_u32) };
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn publisher_slice_child() {
            let Ok(expected_nice) = std::env::var("AGENT_BROWSER_SLICE_CHILD") else {
                return;
            };
            let attr = current().unwrap();
            assert_eq!(attr.policy, 0);
            assert_eq!(attr.nice.to_string(), expected_nice);
            let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
            let mut version = release.split('.').filter_map(|v| v.parse::<u32>().ok());
            if (version.next().unwrap(), version.next().unwrap()) >= (6, 12) {
                assert!(attr.runtime > 0 && attr.runtime <= 1_000_000, "{attr:?}");
            }
            std::thread::spawn(move || assert_eq!(current().unwrap(), attr))
                .join()
                .unwrap();
        }

        #[test]
        fn publisher_slice_is_inherited_without_changing_the_parent() {
            let before = current().unwrap();
            assert_eq!(before.policy, 0);
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "zoom_media_ipc::scheduling::tests::publisher_slice_child",
                ])
                .env("AGENT_BROWSER_SLICE_CHILD", before.nice.to_string());
            super::super::configure_publisher(&mut command);
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
            assert_eq!(current().unwrap(), before);
        }
    }
}

// Compile the producer and consumer protocol into one release. Editing a source
// checkout must never change the publisher loaded by an installed browser.
const SCRIPTS: &[(&str, &str)] = &[
    (
        "zoom-data-channel.mjs",
        include_str!("../../../scripts/zoom-data-channel.mjs"),
    ),
    (
        "zoom-participant-audio.mjs",
        include_str!("../../../scripts/zoom-participant-audio.mjs"),
    ),
    (
        "zoom-video-state.mjs",
        include_str!("../../../scripts/zoom-video-state.mjs"),
    ),
    (
        "received-video-frames.mjs",
        include_str!("../../../scripts/received-video-frames.mjs"),
    ),
    (
        "zoom-video-publisher.mjs",
        include_str!("../../../scripts/zoom-video-publisher.mjs"),
    ),
    (
        "audio-readiness.mjs",
        include_str!("../../../scripts/audio-readiness.mjs"),
    ),
    (
        "parent-lifetime.mjs",
        include_str!("../../../scripts/parent-lifetime.mjs"),
    ),
    (
        "media-clock.mjs",
        include_str!("../../../scripts/media-clock.mjs"),
    ),
    (
        "video-clock.mjs",
        include_str!("../../../scripts/video-clock.mjs"),
    ),
    (
        "pcm-playout.mjs",
        include_str!("../../../scripts/pcm-playout.mjs"),
    ),
    (
        "media-pipe.mjs",
        include_str!("../../../scripts/media-pipe.mjs"),
    ),
    (
        "appended-pcm-source.mjs",
        include_str!("../../../scripts/appended-pcm-source.mjs"),
    ),
    (
        "zoom-speech-source.mjs",
        include_str!("../../../scripts/zoom-speech-source.mjs"),
    ),
    (
        "media-ipc.mjs",
        include_str!("../../../scripts/media-ipc.mjs"),
    ),
    (
        "media-log.mjs",
        include_str!("../../../scripts/media-log.mjs"),
    ),
    (
        "media-files.mjs",
        include_str!("../../../scripts/media-files.mjs"),
    ),
    (
        "zoom-media-protocol.mjs",
        include_str!("../../../scripts/zoom-media-protocol.mjs"),
    ),
    (
        "camera-frame-source.mjs",
        include_str!("../../../scripts/camera-frame-source.mjs"),
    ),
    (
        "worker-video-input.mjs",
        include_str!("../../../scripts/worker-video-input.mjs"),
    ),
    (
        "worker-audio-clock.mjs",
        include_str!("../../../scripts/worker-audio-clock.mjs"),
    ),
    (
        "zoom-media-ports.mjs",
        include_str!("../../../scripts/zoom-media-ports.mjs"),
    ),
    (
        "zoom-media-worker.mjs",
        include_str!("../../../scripts/zoom-media-worker.mjs"),
    ),
];

fn write_publisher(directory: &std::path::Path) -> std::io::Result<PathBuf> {
    let directory = directory.join("publisher");
    std::fs::create_dir(&directory)?;
    for (name, script) in SCRIPTS {
        std::fs::write(directory.join(name), script)?;
    }
    Ok(directory.join("zoom-video-publisher.mjs"))
}

pub(crate) fn publisher_script() -> &'static std::path::Path {
    PUBLISHER.get_or_init(|| {
        let prefix = prefix();
        write_publisher(std::path::Path::new(&prefix).parent().unwrap())
            .expect("Cannot materialize bundled Zoom publisher")
    })
}

pub(crate) fn prefix() -> String {
    let directory = DIRECTORY.get_or_init(|| {
        let root = if cfg!(target_os = "linux") {
            PathBuf::from("/dev/shm")
        } else {
            std::env::temp_dir()
        };
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = root.join(format!("agent-browser-zoom-{}-{nonce}", std::process::id()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&directory)
            .expect("Cannot create private Zoom media IPC directory");
        directory
    });
    directory.join("media").to_string_lossy().into_owned()
}

pub(crate) fn cleanup() {
    if let Some(directory) = DIRECTORY.get() {
        let _ = std::fs::remove_dir_all(directory);
    }
}

/// Normal CDP shutdown must deliver the same leave message as SIGTERM. Merely
/// closing the TCP socket leaves a ghost participant until Zoom's timeout.
pub(crate) fn leave() -> bool {
    if let Some(directory) = DIRECTORY.get() {
        leave_signal(
            &directory.join("media-leave.signal"),
            std::time::Duration::from_millis(750),
        )
    } else {
        true
    }
}

fn leave_signal(path: &std::path::Path, timeout: std::time::Duration) -> bool {
    if !path.exists() {
        return true;
    }
    if std::fs::write(path, "leave\n").is_err() {
        return false;
    }
    let deadline = std::time::Instant::now() + timeout;
    // The independent signaling thread clears this only after sending evt 4103.
    while std::time::Instant::now() < deadline {
        match std::fs::read_to_string(path) {
            Ok(value) if !value.trim().is_empty() => {}
            Ok(_) => return true,
            Err(_) => return false,
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

pub(crate) struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        cleanup();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn normal_close_waits_for_signaling_and_bounds_an_unresponsive_sender() {
        let directory =
            std::env::temp_dir().join(format!("zoom-leave-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("leave.signal");
        std::fs::write(&path, "").unwrap();
        let reader_path = path.clone();
        let worker = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::fs::read_to_string(&reader_path).unwrap() != "leave\n" {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
            std::fs::write(&reader_path, "").unwrap();
        });
        assert!(super::leave_signal(
            &path,
            std::time::Duration::from_secs(1)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        worker.join().unwrap();
        let start = std::time::Instant::now();
        assert!(!super::leave_signal(
            &path,
            std::time::Duration::from_millis(30)
        ));
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "leave\n");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn media_handoff_uses_a_private_memory_directory_on_linux() {
        let prefix = super::prefix();
        let directory = std::path::Path::new(&prefix).parent().unwrap();
        if cfg!(target_os = "linux") {
            assert!(directory.starts_with("/dev/shm"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        assert_eq!(super::prefix(), prefix);
        let publisher = super::publisher_script();
        assert!(publisher.starts_with(directory));
        assert_eq!(
            std::fs::read_to_string(publisher).unwrap(),
            super::SCRIPTS
                .iter()
                .find(|(name, _)| *name == "zoom-video-publisher.mjs")
                .unwrap()
                .1
        );
        // The test process owns this directory; never leave private PCM in RAM.
        super::cleanup();
        assert!(!directory.exists());
    }
}
