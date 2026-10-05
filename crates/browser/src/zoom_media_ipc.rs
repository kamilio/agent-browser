//! Media timers must not wait for a disk journal. Linux's shared-memory
//! filesystem holds the private browser/publisher handoff until browser exit.
use std::path::PathBuf;
use std::sync::OnceLock;

static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
static PUBLISHER: OnceLock<PathBuf> = OnceLock::new();

// Compile the producer and consumer protocol into one release. Editing a source
// checkout must never change the publisher loaded by an installed browser.
const SCRIPTS: &[(&str, &str)] = &[
    (
        "zoom-video-publisher.mjs",
        include_str!("../../../scripts/zoom-video-publisher.mjs"),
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

pub(crate) struct Cleanup;
impl Drop for Cleanup {
    fn drop(&mut self) {
        cleanup();
    }
}

#[cfg(test)]
mod tests {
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
            super::SCRIPTS[0].1
        );
        // The test process owns this directory; never leave private PCM in RAM.
        super::cleanup();
        assert!(!directory.exists());
    }
}
