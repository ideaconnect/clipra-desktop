//! The GPU's DRM render node, for the APIs that open a GPU by its device file (VA-API, ADR 0004),
//! and the dma-bufs the GPU's drivers share buffers with.
//!
//! Vulkan names the node by its device numbers (`VK_EXT_physical_device_drm`); Linux has it as a
//! character device under `/dev/dri`. Other systems have no render nodes, so it is `None` there.

use std::path::PathBuf;

/// The device file of the DRM render node with the device numbers `major` and `minor` (on most
/// Linux systems `/dev/dri/renderD128` for 226 and 128); `None` when there is none, or off Linux.
pub fn render_node_path(major: u32, minor: u32) -> Option<PathBuf> {
    imp::render_node_path(major, minor)
}

/// A dma-buf: the file descriptor a GPU driver gives for a buffer it shares with another driver
/// (Vulkan's `vkGetMemoryFdKHR`, #53), closed when dropped. Only Linux has dma-bufs; elsewhere no
/// driver gives one, and dropping one closes nothing.
#[derive(Debug)]
pub struct Dmabuf(imp::Fd);

impl Dmabuf {
    /// Owns the file descriptor `fd`.
    ///
    /// # Safety
    /// `fd` must be an open file descriptor that nothing else closes.
    pub unsafe fn from_raw(fd: i32) -> Self {
        // SAFETY: the caller's promise.
        Self(unsafe { imp::Fd::from_raw(fd) })
    }

    /// The file descriptor, which stays open as long as `self` lives.
    pub fn raw(&self) -> i32 {
        self.0.raw()
    }
}

/// A Linux device number (`dev_t`) split into its major and minor numbers, as glibc's
/// `gnu_dev_major` and `gnu_dev_minor` split it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn major_minor(dev: u64) -> (u32, u32) {
    let major = ((dev & 0x0000_0000_000f_ff00) >> 8) | ((dev & 0xffff_f000_0000_0000) >> 32);
    let minor = (dev & 0x0000_0000_0000_00ff) | ((dev & 0x0000_0fff_fff0_0000) >> 12);
    (major as u32, minor as u32)
}

#[cfg(target_os = "linux")]
mod imp {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::path::{Path, PathBuf};

    /// An owned file descriptor.
    #[derive(Debug)]
    pub struct Fd(OwnedFd);

    impl Fd {
        /// # Safety
        /// `fd` must be open and owned by nobody else.
        pub unsafe fn from_raw(fd: i32) -> Self {
            // SAFETY: the caller's promise.
            Self(unsafe { OwnedFd::from_raw_fd(fd) })
        }

        pub fn raw(&self) -> i32 {
            self.0.as_raw_fd()
        }
    }

    /// The character device in `/dev/dri` with these numbers (the Flatpak sees `/dev/dri` with
    /// `--device=dri`).
    pub fn render_node_path(major: u32, minor: u32) -> Option<PathBuf> {
        let mut nodes: Vec<PathBuf> = std::fs::read_dir(Path::new("/dev/dri"))
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                std::fs::metadata(path).is_ok_and(|m| {
                    m.file_type().is_char_device() && super::major_minor(m.rdev()) == (major, minor)
                })
            })
            .collect();
        nodes.sort();
        nodes.into_iter().next()
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::path::PathBuf;

    /// No dma-bufs off Linux: a number nothing closes.
    #[derive(Debug)]
    pub struct Fd(i32);

    impl Fd {
        /// # Safety
        /// None off Linux; kept for the same signature.
        pub unsafe fn from_raw(fd: i32) -> Self {
            Self(fd)
        }

        pub fn raw(&self) -> i32 {
            self.0
        }
    }

    /// No DRM render nodes off Linux.
    pub fn render_node_path(_major: u32, _minor: u32) -> Option<PathBuf> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// glibc's `gnu_dev_makedev`, to build the numbers the tests split.
    fn makedev(major: u64, minor: u64) -> u64 {
        ((major & 0x0000_0fff) << 8)
            | ((major & 0xffff_f000) << 32)
            | (minor & 0x0000_00ff)
            | ((minor & 0xffff_ff00) << 12)
    }

    #[test]
    fn device_numbers_split_as_glibc_splits_them() {
        // 226:128 is the first render node on Linux.
        assert_eq!(major_minor(0xe280), (226, 128));
        assert_eq!(major_minor(makedev(226, 128)), (226, 128));
        // Numbers past the old 8-bit minor and 12-bit major use the high bits.
        assert_eq!(major_minor(makedev(4095, 255)), (4095, 255));
        assert_eq!(major_minor(makedev(4096, 256)), (4096, 256));
        assert_eq!(
            major_minor(makedev(0xfff_ffff, 0xffff_ffff)),
            (0xfff_ffff, 0xffff_ffff)
        );
    }

    /// The real system, whatever it has: the lookup returns, and finds nothing for numbers that
    /// no device has.
    #[test]
    fn looking_up_a_render_node_returns() {
        let node = render_node_path(226, 128);
        eprintln!("226:128: {node:?}");
        assert_eq!(render_node_path(0, 0), None);
    }
}
