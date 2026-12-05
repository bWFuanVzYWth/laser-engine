#include "../native/bridge.h"
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <limits>
#include <stdexcept>
#include <vulkan/vulkan.h>

#include "sl.h"
#include "sl_matrix_helpers.h"

// 与 Rust 公共 Runtime 共用录制入口；C++ 只负责测试图像、队列与读回。
extern "C" int rr_test_frames(PFN_vkGetDeviceProcAddr get_proc,
                              PFN_vkGetPhysicalDeviceMemoryProperties memory_properties,
                              VkPhysicalDevice physical, VkDevice device, uint32_t family,
                              void *runtime,
                              int (*evaluate)(void *, const SeSlFrame *, const SeSlImage *),
                              SeSlSize size, bool use_mask, uint64_t iterations,
                              uint64_t *elapsed_ns) try {
    const auto create_image =
        reinterpret_cast<PFN_vkCreateImage>(get_proc(device, "vkCreateImage"));
    const auto requirements = reinterpret_cast<PFN_vkGetImageMemoryRequirements>(
        get_proc(device, "vkGetImageMemoryRequirements"));
    const auto allocate =
        reinterpret_cast<PFN_vkAllocateMemory>(get_proc(device, "vkAllocateMemory"));
    const auto bind =
        reinterpret_cast<PFN_vkBindImageMemory>(get_proc(device, "vkBindImageMemory"));
    const auto create_view =
        reinterpret_cast<PFN_vkCreateImageView>(get_proc(device, "vkCreateImageView"));
    const auto create_pool =
        reinterpret_cast<PFN_vkCreateCommandPool>(get_proc(device, "vkCreateCommandPool"));
    const auto allocate_cmd = reinterpret_cast<PFN_vkAllocateCommandBuffers>(
        get_proc(device, "vkAllocateCommandBuffers"));
    const auto begin =
        reinterpret_cast<PFN_vkBeginCommandBuffer>(get_proc(device, "vkBeginCommandBuffer"));
    const auto barrier =
        reinterpret_cast<PFN_vkCmdPipelineBarrier>(get_proc(device, "vkCmdPipelineBarrier"));
    const auto clear =
        reinterpret_cast<PFN_vkCmdClearColorImage>(get_proc(device, "vkCmdClearColorImage"));
    const auto end =
        reinterpret_cast<PFN_vkEndCommandBuffer>(get_proc(device, "vkEndCommandBuffer"));
    const auto get_queue =
        reinterpret_cast<PFN_vkGetDeviceQueue>(get_proc(device, "vkGetDeviceQueue"));
    const auto submit = reinterpret_cast<PFN_vkQueueSubmit>(get_proc(device, "vkQueueSubmit"));
    const auto wait = reinterpret_cast<PFN_vkQueueWaitIdle>(get_proc(device, "vkQueueWaitIdle"));
    const auto create_buffer =
        reinterpret_cast<PFN_vkCreateBuffer>(get_proc(device, "vkCreateBuffer"));
    const auto buffer_requirements = reinterpret_cast<PFN_vkGetBufferMemoryRequirements>(
        get_proc(device, "vkGetBufferMemoryRequirements"));
    const auto bind_buffer =
        reinterpret_cast<PFN_vkBindBufferMemory>(get_proc(device, "vkBindBufferMemory"));
    const auto copy =
        reinterpret_cast<PFN_vkCmdCopyImageToBuffer>(get_proc(device, "vkCmdCopyImageToBuffer"));
    const auto map = reinterpret_cast<PFN_vkMapMemory>(get_proc(device, "vkMapMemory"));
    const auto unmap = reinterpret_cast<PFN_vkUnmapMemory>(get_proc(device, "vkUnmapMemory"));
    VkPhysicalDeviceMemoryProperties mp{};
    memory_properties(physical, &mp);
    auto type = [&](uint32_t bits, VkMemoryPropertyFlags flags) {
        for (uint32_t i = 0; i < mp.memoryTypeCount; ++i)
            if ((bits & (1 << i)) && (mp.memoryTypes[i].propertyFlags & flags) == flags)
                return i;
        return UINT32_MAX;
    };
    VkImage images[SE_SL_IMAGE_COUNT]{};
    VkImageView views[SE_SL_IMAGE_COUNT]{};
    VkDeviceMemory allocations[SE_SL_IMAGE_COUNT]{};
    SeSlFrame frame{};
    frame.reset = 1;
    frame.near_plane = .1f;
    frame.far_plane = 1000;
    frame.fov = 1.2f;
    frame.aspect = 16.f / 9.f;
    frame.up[1] = 1;
    frame.right[0] = 1;
    frame.forward[2] = 1;
    sl::float4x4 id{};
    for (unsigned i = 0; i < 4; ++i)
        (&id[i].x)[i] = 1;
    std::memcpy(frame.world_to_view, &id, 64);
    std::memcpy(frame.view_to_world, &id, 64);
    std::memcpy(frame.clip_to_previous, &id, 64);
    std::memcpy(frame.previous_to_clip, &id, 64);
    frame.view_to_clip[0] = 1 / (std::tan(frame.fov / 2) * frame.aspect);
    frame.view_to_clip[5] = 1 / std::tan(frame.fov / 2);
    frame.view_to_clip[10] = frame.far_plane / (frame.far_plane - frame.near_plane);
    frame.view_to_clip[11] = 1;
    frame.view_to_clip[14] = -frame.near_plane * frame.view_to_clip[10];
    sl::float4x4 projection, inverse;
    std::memcpy(&projection, frame.view_to_clip, sizeof(projection));
    sl::matrixFullInvert(inverse, projection);
    std::memcpy(frame.clip_to_view, &inverse, 64);
    const VkFormat formats[] = {VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R32_SFLOAT,
                                VK_FORMAT_R16G16_SFLOAT,       VK_FORMAT_R16G16B16A16_SFLOAT,
                                VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R16G16B16A16_SFLOAT,
                                VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R32_SFLOAT,
                                VK_FORMAT_R16G16_SFLOAT,       VK_FORMAT_R16G16B16A16_SFLOAT};
    const VkImageSubresourceRange range{VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    for (uint32_t i = 0; i < SE_SL_IMAGE_COUNT; ++i) {
        auto &desc = frame.images[i];
        desc.width = i == 6 ? 1920 : size.width;
        desc.height = i == 6 ? 1080 : size.height;
        desc.format = i == SE_SL_SPECULAR_HIT_DISTANCE ? VK_FORMAT_R8_UNORM : formats[i];
        desc.layout = VK_IMAGE_LAYOUT_GENERAL;
        desc.usage = VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT |
                     VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
        VkImageCreateInfo ci{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
        ci.imageType = VK_IMAGE_TYPE_2D;
        ci.format = formats[i];
        ci.extent = {desc.width, desc.height, 1};
        ci.mipLevels = ci.arrayLayers = 1;
        ci.samples = VK_SAMPLE_COUNT_1_BIT;
        ci.usage = desc.usage;
        if (create_image(device, &ci, nullptr, &images[i]))
            throw std::runtime_error("Vulkan test resource operation failed");
        VkMemoryRequirements mr{};
        requirements(device, images[i], &mr);
        VkMemoryAllocateInfo ai{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
        ai.allocationSize = mr.size;
        ai.memoryTypeIndex = type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
        if (allocate(device, &ai, nullptr, &allocations[i]) ||
            bind(device, images[i], allocations[i], 0))
            throw std::runtime_error("Vulkan test resource operation failed");
        VkImageViewCreateInfo vi{VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO};
        vi.image = images[i];
        vi.viewType = VK_IMAGE_VIEW_TYPE_2D;
        vi.format = formats[i];
        vi.subresourceRange = range;
        if (create_view(device, &vi, nullptr, &views[i]))
            throw std::runtime_error("Vulkan test resource operation failed");
        desc.image = (uint64_t)images[i];
        desc.view = (uint64_t)views[i];
        desc.memory = (uint64_t)allocations[i];
    }
    VkBuffer readback{};
    VkDeviceMemory host_memory{};
    VkBufferCreateInfo bci{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
    bci.size = 1920 * 1080 * 8;
    bci.usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT;
    if (create_buffer(device, &bci, nullptr, &readback))
        throw std::runtime_error("Vulkan test resource operation failed");
    VkMemoryRequirements br{};
    buffer_requirements(device, readback, &br);
    VkMemoryAllocateInfo bai{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    bai.allocationSize = br.size;
    bai.memoryTypeIndex = type(br.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                                      VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    if (allocate(device, &bai, nullptr, &host_memory) ||
        bind_buffer(device, readback, host_memory, 0))
        throw std::runtime_error("Vulkan test resource operation failed");
    VkCommandPool pool{};
    VkCommandPoolCreateInfo pci{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    pci.queueFamilyIndex = family;
    if (create_pool(device, &pci, nullptr, &pool))
        throw std::runtime_error("Vulkan test resource operation failed");
    VkCommandBuffer cmd{};
    VkCommandBufferAllocateInfo cai{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
    cai.commandPool = pool;
    cai.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    cai.commandBufferCount = 1;
    if (allocate_cmd(device, &cai, &cmd))
        throw std::runtime_error("Vulkan test resource operation failed");
    VkCommandBufferBeginInfo cbi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    cbi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    if (begin(cmd, &cbi) != VK_SUCCESS)
        throw std::runtime_error("vkBeginCommandBuffer failed");
    const VkClearColorValue colors[] = {
        {{.25f, .3f, .4f, 1}},
        {{10, 0, 0, 0}},
        {{0, 0, 0, 0}},
        {{0, 0, -1, 1}},
        {{.5f, .5f, .5f, 1}},
        {{.04f, .04f, .04f, 1}},
        {{std::numeric_limits<float>::quiet_NaN(), std::numeric_limits<float>::quiet_NaN(),
          std::numeric_limits<float>::quiet_NaN(), 0}},
        {{0, 0, 0, 0}},
        {{0, 0, 0, 0}},
        {{.5f, .5f, .5f, 1}}}; // 静态场景，两种稠密运动均为零像素。
    for (uint32_t i = 0; i < SE_SL_IMAGE_COUNT; ++i) {
        VkImageMemoryBarrier ib{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
        ib.oldLayout = VK_IMAGE_LAYOUT_UNDEFINED;
        ib.newLayout = VK_IMAGE_LAYOUT_GENERAL;
        ib.srcQueueFamilyIndex = ib.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        ib.image = images[i];
        ib.subresourceRange = range;
        ib.dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        barrier(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0,
                nullptr, 0, nullptr, 1, &ib);
        clear(cmd, images[i], VK_IMAGE_LAYOUT_GENERAL, &colors[i], 1, &range);
    }
    VkMemoryBarrier ready{VK_STRUCTURE_TYPE_MEMORY_BARRIER};
    ready.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
    ready.dstAccessMask = VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT;
    barrier(cmd, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1,
            &ready, 0, nullptr, 0, nullptr);
    VkQueue queue{};
    get_queue(device, family, 0, &queue);
    VkSubmitInfo si{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    si.commandBufferCount = 1;
    si.pCommandBuffers = &cmd;
    auto finish = [&]() {
        if (end(cmd) || submit(queue, 1, &si, VK_NULL_HANDLE) || wait(queue))
            throw std::runtime_error("RR fixture submission failed");
    };
    auto reset = reinterpret_cast<PFN_vkResetCommandPool>(get_proc(device, "vkResetCommandPool"));
    auto record = [&]() {
        if (reset(device, pool, 0) || begin(cmd, &cbi))
            throw std::runtime_error("RR fixture recording failed");
    };
    finish();
    frame.command = (uint64_t)cmd;
    const auto mask = frame.images[SE_SL_SPECULAR_HIT_DISTANCE];
    frame.images[SE_SL_SPECULAR_HIT_DISTANCE] = {};
    int result = 0;
    // 首帧预热；后续帧的录制、提交与等待计入基准。读回和资源创建放在计时区外。
    const VkMemoryBarrier dependency{VK_STRUCTURE_TYPE_MEMORY_BARRIER, nullptr,
                                     VK_ACCESS_MEMORY_WRITE_BIT,
                                     VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT};
    using Clock = std::chrono::steady_clock;
    Clock::time_point start;
    for (uint64_t i = 0; i <= iterations; ++i) {
        if (i == 1)
            start = Clock::now();
        record();
        barrier(cmd, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1,
                &dependency, 0, nullptr, 0, nullptr);
        frame.index = static_cast<uint32_t>(i);
        frame.reset = i == 0;
        result = evaluate(runtime, &frame, use_mask ? &mask : nullptr);
        if (result)
            break;
        finish();
    }
    if (!result && iterations)
        *elapsed_ns =
            std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - start).count();
    if (!result) {
        record();
        VkImageMemoryBarrier ib{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
        ib.srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT;
        ib.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
        ib.oldLayout = VK_IMAGE_LAYOUT_GENERAL;
        ib.newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
        ib.srcQueueFamilyIndex = ib.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        ib.image = images[6];
        ib.subresourceRange = range;
        barrier(cmd, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0,
                nullptr, 0, nullptr, 1, &ib);
        VkBufferImageCopy region{};
        region.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        region.imageExtent = {1920, 1080, 1};
        copy(cmd, images[6], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, readback, 1, &region);
        VkMemoryBarrier host_read{VK_STRUCTURE_TYPE_MEMORY_BARRIER};
        host_read.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        host_read.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
        barrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &host_read,
                0, nullptr, 0, nullptr);
    }
    if (!result) {
        finish();
        void *bytes{};
        if (map(device, host_memory, 0, VK_WHOLE_SIZE, 0, &bytes) != VK_SUCCESS)
            throw std::runtime_error("vkMapMemory failed");
        auto data = (uint16_t *)bytes;
        uint64_t nonfinite = 0, nonzero = 0;
        for (size_t p = 0; p < 1920 * 1080; ++p)
            for (size_t c = 0; c < 3; ++c) {
                const auto v = data[4 * p + c];
                nonfinite += ((v & 0x7c00) == 0x7c00);
                nonzero += (v & 0x7fff) != 0;
            }
        if (!iterations)
            std::printf("output_rgb_half nonfinite=%llu nonzero=%llu center=%x,%x,%x\n", nonfinite,
                        nonzero, data[4 * (540 * 1920 + 960)], data[4 * (540 * 1920 + 960) + 1],
                        data[4 * (540 * 1920 + 960) + 2]);
        unmap(device, host_memory);
        if (nonfinite || nonzero != 1920u * 1080u * 3u)
            result = 5;
    }
    reinterpret_cast<PFN_vkDestroyCommandPool>(get_proc(device, "vkDestroyCommandPool"))(
        device, pool, nullptr);
    for (uint32_t i = 0; i < SE_SL_IMAGE_COUNT; ++i) {
        reinterpret_cast<PFN_vkDestroyImageView>(get_proc(device, "vkDestroyImageView"))(
            device, views[i], nullptr);
        reinterpret_cast<PFN_vkDestroyImage>(get_proc(device, "vkDestroyImage"))(device, images[i],
                                                                                 nullptr);
        reinterpret_cast<PFN_vkFreeMemory>(get_proc(device, "vkFreeMemory"))(device, allocations[i],
                                                                             nullptr);
    }
    reinterpret_cast<PFN_vkDestroyBuffer>(get_proc(device, "vkDestroyBuffer"))(device, readback,
                                                                               nullptr);
    reinterpret_cast<PFN_vkFreeMemory>(get_proc(device, "vkFreeMemory"))(device, host_memory,
                                                                         nullptr);
    return result;
}

catch (const std::exception &e) {
    std::fprintf(stderr, "RR fixture: %s\n", e.what());
    return -1;
} catch (...) {
    return -1;
}
