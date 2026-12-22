//! `wl_shm` 双缓冲。
//!
//! 只做一件事：把 `SoftBackend` 的 BGRA 像素放进 compositor 能读的共享内存，
//! 并跟踪 `wl_buffer.release`。没有 GPU、没有 dmabuf，也不依赖 C 库。

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use wayrs_client::protocol::{wl_shm, wl_shm_pool, WlBuffer, WlShm};
use wayrs_client::Connection;

/// 一块由 memfd 支撑的像素缓冲。
pub(crate) struct ShmBuffer {
    /// `wl_buffer`；`None` 表示已经销毁。
    pub(crate) buffer: Option<WlBuffer>,
    /// 只用于销毁 pool；buffer 本身由 `wl_buffer` 句柄跟踪。
    pool: Option<wl_shm_pool::WlShmPool>,
    ptr: *mut u8,
    len: usize,
    pub(crate) width: u32,
    pub(crate) height: u32,
    stride: u32,
    /// compositor 是否仍在使用这块 buffer。
    pub(crate) busy: bool,
}

// `ShmBuffer` 只被创建它的窗口线程访问；裸指针是 mmap 的只读/可写映射。
// 不把它跨线程发送，因此这里不实现 Send/Sync。

impl ShmBuffer {
    /// 分配一块 `width * height * 4` 的 ARGB8888 buffer。
    pub(crate) fn new<D>(
        conn: &mut Connection<D>,
        shm: &WlShm,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let width = width.max(1);
        let height = height.max(1);
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| "Wayland buffer stride overflow".to_string())?;
        let size = stride
            .checked_mul(height)
            .ok_or_else(|| "Wayland buffer size overflow".to_string())?;
        let size_usize = size as usize;

        let fd = create_memfd(size)?;
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size_usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(format!(
                "Wayland shm mmap 失败：{}",
                io::Error::last_os_error()
            ));
        }

        let pool = shm.create_pool(conn, fd, size as i32);
        let buffer = pool.create_buffer(
            conn,
            0,
            width as i32,
            height as i32,
            stride as i32,
            wl_shm::Format::Argb8888,
        );

        Ok(Self {
            buffer: Some(buffer),
            pool: Some(pool),
            ptr: ptr.cast(),
            len: size_usize,
            width,
            height,
            stride,
            busy: false,
        })
    }

    /// 把整帧 BGRA 像素复制进共享内存。
    pub(crate) fn copy_from(&mut self, pixels: &[u8]) -> Result<(), String> {
        let expected = self.stride as usize * self.height as usize;
        if pixels.len() != expected {
            return Err(format!(
                "Wayland 像素长度不匹配：got={}, expected={expected}",
                pixels.len()
            ));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.ptr, expected);
        }
        Ok(())
    }

    /// 交给 compositor 使用；调用方负责随后 commit。
    pub(crate) fn mark_busy(&mut self) {
        self.busy = true;
    }

    /// 收到 `wl_buffer.release` 后调用。
    pub(crate) fn mark_released(&mut self) {
        self.busy = false;
    }

    /// 当前 buffer 的 `wl_buffer` 句柄；只在上屏时使用。
    pub(crate) fn wl_buffer(&self) -> Option<WlBuffer> {
        self.buffer
    }

    /// 尺寸是否与目标一致。
    pub(crate) fn matches(&self, width: u32, height: u32) -> bool {
        self.width == width && self.height == height
    }

    /// 显式销毁协议对象；`Drop` 只释放本地映射。
    pub(crate) fn destroy<D>(&mut self, conn: &mut Connection<D>) {
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy(conn);
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy(conn);
        }
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr.cast(), self.len);
            }
            self.ptr = std::ptr::null_mut();
            self.len = 0;
        }
    }
}

fn create_memfd(size: u32) -> Result<OwnedFd, String> {
    let name = c"y901-wayland-shm";
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(format!(
            "Wayland memfd_create 失败：{}",
            io::Error::last_os_error()
        ));
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let rc = unsafe { libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) };
    if rc != 0 {
        return Err(format!(
            "Wayland ftruncate 失败：{}",
            io::Error::last_os_error()
        ));
    }
    Ok(fd)
}
