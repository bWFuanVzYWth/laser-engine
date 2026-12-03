//! 在创建光追管线的线程及其有界工作线程上共同执行 Vulkan 延迟主机操作。
use ash::{khr, vk};
use std::thread;

/// 返回管线所有权，或释放驱动在失败时已经创建的句柄。函数返回前所有工作线程均已退出。
///
/// # Safety
/// `instance`、`device` 和创建描述中的 Vulkan 对象必须匹配并在调用期间有效。
/// 设备须启用 KHR_ray_tracing_pipeline 及其依赖。所有嵌套指针和特化数据须持续有效。
pub unsafe fn create_ray_pipeline(
    instance: &ash::Instance,
    device: &ash::Device,
    rt: &khr::ray_tracing_pipeline::Device,
    info: &vk::RayTracingPipelineCreateInfoKHR<'_>,
) -> Result<vk::Pipeline, vk::Result> {
    let api = khr::deferred_host_operations::Device::new(instance, device);
    unsafe {
        let op = api.create_deferred_operation(None)?;
        // ash 的批量封装在调用返回时便读取结果数组。延迟创建时输出槽须保活至 join 完成。
        let mut pipeline = vk::Pipeline::null();
        let mut status = (rt.fp().create_ray_tracing_pipelines_khr)(
            device.handle(),
            op,
            vk::PipelineCache::null(),
            1,
            info,
            std::ptr::null(),
            &mut pipeline,
        );
        if status == vk::Result::OPERATION_DEFERRED_KHR {
            let count = thread::available_parallelism()
                .map_or(1, usize::from)
                .min(api.get_deferred_operation_max_concurrency(op) as usize)
                .max(1);
            let join = || loop {
                match api.deferred_operation_join(op) {
                    Err(vk::Result::THREAD_IDLE_KHR) => thread::yield_now(),
                    _ => break,
                }
            };
            thread::scope(|scope| {
                for _ in 1..count {
                    // 无法分配额外主机线程时，调用线程仍可执行全部驱动任务。
                    if thread::Builder::new().spawn_scoped(scope, &join).is_err() {
                        break;
                    }
                }
                join();
            });
            status = loop {
                match api.get_deferred_operation_result(op) {
                    Ok(()) => break vk::Result::SUCCESS,
                    Err(vk::Result::NOT_READY) => join(),
                    Err(e) => break e,
                }
            };
        } else if status == vk::Result::OPERATION_NOT_DEFERRED_KHR {
            // 此时 op 已完成。销毁前读取最终结果，让验证层完成输出句柄的登记。
            status = api
                .get_deferred_operation_result(op)
                .err()
                .unwrap_or(vk::Result::SUCCESS);
        }
        api.destroy_deferred_operation(op, None);
        match status {
            vk::Result::SUCCESS => Ok(pipeline),
            error => {
                if pipeline != vk::Pipeline::null() {
                    device.destroy_pipeline(pipeline, None);
                }
                Err(error)
            }
        }
    }
}
