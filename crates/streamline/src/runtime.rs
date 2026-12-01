use crate::{Application, Error, EvaluationFailure, Frame, Init, Quality, Resource};
use libffi::middle::{Cif, Closure, Type};
use std::{
    ffi::{CStr, OsString, c_char, c_void},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
};

#[repr(C)]
struct Identity {
    engine_version: *const c_char,
    project_id: *const c_char,
}

type LogCallback = unsafe extern "C" fn(i32, *const c_char);

unsafe extern "C" {
    fn rr_new() -> *mut c_void;
    fn rr_initialize(
        handle: *mut c_void,
        application: &Identity,
        early: bool,
        directory: *const u16,
    ) -> i32;
    fn rr_interposer_path(handle: *mut c_void) -> *const u16;
    fn rr_attach(handle: *mut c_void, device: &Init) -> i32;
    fn rr_configure(
        handle: *mut c_void,
        width: u32,
        height: u32,
        quality: u32,
        size: *mut [u32; 2],
    ) -> i32;
    fn rr_evaluate(handle: *mut c_void, frame: &Frame, mask: *const Resource) -> i32;
    fn rr_release(handle: *mut c_void) -> i32;
    fn rr_shutdown(handle: *mut c_void) -> i32;
    fn rr_error(handle: *mut c_void) -> *const c_char;
    fn rr_log(handle: *mut c_void, kind: i32, text: *const c_char);
}

// SDK 的回调没有 userdata。初始化时将稳定的原生 owner 地址绑定到本次会话的回调，
// SDK 关闭后才释放。来自其他线程的回调只读固定线程 ID。
#[unsafe(no_mangle)]
unsafe extern "C" fn rr_bind_logger(
    owner: *const *mut c_void,
    out: *mut LogCallback,
) -> *mut c_void {
    unsafe extern "C" fn log(
        _: &libffi::low::ffi_cif,
        _: &mut (),
        args: *const *const c_void,
        owner: &*mut c_void,
    ) {
        unsafe {
            rr_log(
                *owner,
                *(*args).cast::<i32>(),
                *(*args.add(1)).cast::<*const c_char>(),
            )
        }
    }
    let cif = Cif::new([Type::i32(), Type::pointer()], Type::void());
    let Ok(logger) = Closure::try_new(cif, log, unsafe { &*owner }) else {
        return ptr::null_mut();
    };
    unsafe { *out = *logger.instantiate_code_ptr::<LogCallback>() };
    Box::into_raw(Box::new(logger)).cast()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn rr_unbind_logger(logger: *mut c_void) {
    drop(unsafe { Box::from_raw(logger.cast::<Closure<'_>>()) });
}

/// 宿主选择 Vulkan 的加载方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hooking {
    /// 宿主已自行启用所需 Vulkan 扩展及特性。
    Manual,
    /// 在创建 Vulkan instance 前初始化，通过 interposer 加载 Vulkan。
    Early,
}

/// 进程中唯一的 SDK owner。所有操作在创建线程上执行，Runtime 独占借用此 owner。
pub struct Process {
    raw: *mut c_void,
}

impl Process {
    /// 使用宿主的项目身份加载已部署的 SDK。
    ///
    /// # Safety
    /// 宿主独占进程内所有 Streamline 调用。early 模式须在创建 Vulkan 前初始化，
    /// 关闭后直到进程退出不得再次初始化。SDK 清理失败时保留 owner，此时须退出进程。
    pub unsafe fn new(application: Application<'_>, hooking: Hooking) -> Result<Self, Error> {
        unsafe { Self::initialize(application, hooking, ptr::null()) }
    }

    /// 从指定的绝对目录加载应用随附的 DLL，支持与宿主可执行文件分开部署。
    /// # Safety
    /// 除 [Self::new] 的进程独占契约外，目录须由宿主控制并包含匹配的签名运行库。
    pub unsafe fn from_directory(
        application: Application<'_>,
        hooking: Hooking,
        dir: &Path,
    ) -> Result<Self, Error> {
        let mut path: Vec<u16> = dir.as_os_str().encode_wide().collect();
        if !dir.is_absolute() || path.contains(&0) {
            return Err(Error {
                code: -1,
                detail: "invalid absolute SDK runtime directory".into(),
            });
        }
        path.push(0);
        unsafe { Self::initialize(application, hooking, path.as_ptr()) }
    }

    unsafe fn initialize(
        application: Application<'_>,
        hooking: Hooking,
        directory: *const u16,
    ) -> Result<Self, Error> {
        let raw = unsafe { rr_new() };
        if raw.is_null() {
            return Err(Error {
                code: -1,
                detail: "cannot allocate SDK context".into(),
            });
        }
        let owner = Self { raw };
        let id = Identity {
            engine_version: application.engine_version.as_ptr(),
            project_id: application.project_id.as_ptr(),
        };
        owner.check(unsafe { rr_initialize(raw, &id, hooking == Hooking::Early, directory) })?;
        Ok(owner)
    }

    fn check(&self, code: i32) -> Result<(), Error> {
        if code == 0 {
            return Ok(());
        }
        let detail = unsafe { CStr::from_ptr(rr_error(self.raw)) }
            .to_string_lossy()
            .into_owned();
        Err(Error { code, detail })
    }

    /// early 模式的代理 DLL 绝对路径，供 ash::Entry::load_from 使用。
    pub fn interposer_path(&self) -> Option<PathBuf> {
        if self.raw.is_null() {
            return None;
        }
        let path = unsafe { rr_interposer_path(self.raw) };
        if path.is_null() {
            return None;
        }
        let len = (0..32768).find(|&i| unsafe { *path.add(i) } == 0)?;
        Some(OsString::from_wide(unsafe { std::slice::from_raw_parts(path, len) }).into())
    }

    /// 借入宿主的设备及图形/计算队列。
    /// # Safety
    /// 所有句柄来自同一活动 Vulkan 设备，queue family/index 有效，所需扩展和特性
    /// 已实际启用。宿主须在 SDK 完成释放、关闭后销毁设备；early 模式使用代理创建的句柄。
    pub unsafe fn attach(&mut self, device: Init) -> Result<Runtime<'_>, Error> {
        if self.raw.is_null() {
            return Err(Error {
                code: -1,
                detail: "Streamline already shut down".into(),
            });
        }
        self.check(unsafe { rr_attach(self.raw, &device) })?;
        Ok(Runtime {
            process: Owner::Borrowed(self),
            attached: true,
        })
    }

    /// 转移单所有者给设备会话，适合由渲染器持有至设备销毁。
    /// # Safety
    /// 与 attach 相同，所有提交完成后先释放此会话，再销毁设备。
    pub unsafe fn attach_owned(self, device: Init) -> Result<Runtime<'static>, Error> {
        if self.raw.is_null() {
            return Err(Error {
                code: -1,
                detail: "Streamline already shut down".into(),
            });
        }
        self.check(unsafe { rr_attach(self.raw, &device) })?;
        Ok(Runtime {
            process: Owner::Owned(self),
            attached: true,
        })
    }

    /// 先关闭 plugin 再销毁宿主设备。错误时保留所有者，可重试。
    pub fn close(&mut self) -> Result<(), Error> {
        if !self.raw.is_null() {
            self.check(unsafe { rr_shutdown(self.raw) })?;
            self.raw = ptr::null_mut();
        }
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if let Err(err) = self.close() {
            eprintln!("Streamline shutdown: {err}");
        }
    }
}

/// 同一设备上串行录制 RR。重配、释放前须由宿主等待全部相关 GPU 工作。
pub struct Runtime<'p> {
    process: Owner<'p>,
    attached: bool,
}
enum Owner<'p> {
    Borrowed(&'p mut Process),
    Owned(Process),
}
impl std::ops::Deref for Owner<'_> {
    type Target = Process;
    fn deref(&self) -> &Process {
        match self {
            Self::Borrowed(p) => p,
            Self::Owned(p) => p,
        }
    }
}
impl Runtime<'_> {
    /// 切换质量和最终输出尺寸，返回 SDK 查询的实际输入尺寸。
    pub fn configure(&mut self, output: [u32; 2], quality: Quality) -> Result<[u32; 2], Error> {
        let mut input = [0; 2];
        self.process.check(unsafe {
            rr_configure(
                self.process.raw,
                output[0],
                output[1],
                quality as u32,
                &mut input,
            )
        })?;
        Ok(input)
    }

    /// 在当前命令缓冲中录制 RR。显露掩码为输入尺寸的 R8_UNORM，1 表示拒绝历史。
    /// # Safety
    /// 宿主独占正在录制的 command/queue，所有图像满足 Frame 契约。宿主在求值前后建立
    /// 正确的依赖，保活图像至 GPU 完成。在 configure、close 或 drop 前完成此前提交。
    /// SDK 异常时必须丢弃整个命令缓冲。取消录制或求值失败后，重配并在下一帧重置历史。
    pub unsafe fn evaluate(
        &mut self,
        frame: &Frame,
        mask: Option<&Resource>,
    ) -> Result<(), EvaluationFailure> {
        self.process
            .check(unsafe {
                rr_evaluate(
                    self.process.raw,
                    frame,
                    mask.map_or(ptr::null(), ptr::from_ref),
                )
            })
            .map_err(Into::into)
    }

    /// 释放 feature 资源。错误时保留当前状态以便重试。
    pub fn close(&mut self) -> Result<(), Error> {
        if self.attached {
            self.process
                .check(unsafe { rr_release(self.process.raw) })?;
            self.attached = false;
        }
        Ok(())
    }
}
impl Drop for Runtime<'_> {
    fn drop(&mut self) {
        if let Err(err) = self.close() {
            eprintln!("Streamline release: {err}");
        }
    }
}
