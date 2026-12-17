//! Whether the window is drawn in software or under WSL, and reduced motion.

use gpui::Window;

/// The window is drawn by a software renderer, such as lavapipe on WSL.
static SOFTWARE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Note whether `window` is drawn in software. Each frame then costs the
/// processor, which typing and clicks wait on, so motion stops app-wide:
/// no scene or fades, and spinners hold still.
pub(in crate::desktop) fn note_renderer(window: &Window, cx: &mut gpui::App) {
    let name = window.gpu_specs().map(|specs| {
        (
            specs.is_software_emulated,
            format!("{} {}", specs.device_name, specs.driver_name),
        )
    });
    let software = name
        .as_ref()
        .is_some_and(|(emulated, name)| *emulated || software_named(name));
    let wsl = under_wsl() || name.is_some_and(|(_, name)| wsl_named(&name));
    if software || wsl {
        if software {
            tracing::info!(
                event = "software_renderer",
                "Drawn in software: motion is off"
            );
        } else {
            tracing::info!(event = "wsl_renderer", "Drawn on WSL: motion is off");
        }
        SOFTWARE.store(true, std::sync::atomic::Ordering::Relaxed);
        cx.set_reduce_motion(true);
    }
}

/// A renderer named as one that draws on the processor, which Vulkan and
/// OpenGL may not report as such.
fn software_named(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "llvmpipe",
        "lavapipe",
        "softpipe",
        "swiftshader",
        "basic render",
    ]
    .iter()
    .any(|software| name.contains(software))
}

/// A renderer on Linux that draws through Windows' Direct3D 12, as on WSL.
fn wsl_named(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    cfg!(target_os = "linux")
        && ["d3d12", "direct3d12", "dozen"]
            .iter()
            .any(|bridge| name.contains(bridge))
}

/// Windows' Linux, whose windows reach the screen through a remote
/// display, so each frame costs far more than on a computer's own screen.
pub(in crate::desktop) fn under_wsl() -> bool {
    cfg!(target_os = "linux")
        && (std::env::var_os("WSL_DISTRO_NAME").is_some_and(|name| !name.is_empty())
            || std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .is_ok_and(|release| release.to_ascii_lowercase().contains("microsoft")))
}

/// The system asks for less motion, or the window is drawn in software: no
/// scene, and screens change at once. The system's choice is read once,
/// the first time it is asked.
pub(in crate::desktop) fn reduce_motion() -> bool {
    reduce_motion_with(
        SOFTWARE.load(std::sync::atomic::Ordering::Relaxed),
        system_reduce_motion,
    )
}

fn reduce_motion_with(software_or_wsl: bool, system: impl FnOnce() -> bool) -> bool {
    software_or_wsl || system()
}

fn system_reduce_motion() -> bool {
    static REDUCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *REDUCE.get_or_init(query_system_reduce_motion)
}

#[cfg(target_os = "macos")]
fn query_system_reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(not(target_os = "macos"))]
fn query_system_reduce_motion() -> bool {
    false
}
