#include "bridge.h"
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <array>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <memory>
#include <new>
#include <string>
#include <vulkan/vulkan.h>
#include <windows.h>

#include "sl.h"
#include "sl_dlss_d.h"
#include "sl_helpers_vk.h"

static_assert(sizeof(SeSlInit) == 32);
static_assert(sizeof(SeSlImage) == 48);
static_assert(sizeof(SeSlFrame) == 952);
static_assert(offsetof(SeSlFrame, images) == 472);

extern "C" void *rr_bind_logger(RrContext *const *owner, sl::PFun_LogMessageCallback **);
extern "C" void rr_unbind_logger(void *);

struct RrContext {
    HMODULE module{};
    bool initialized{}, interposed{}, evaluated{}, configured{};
    std::wstring directory, interposer_path;
    std::string engine_version, project_id;
    const wchar_t *plugin_path{};
    sl::ViewportHandle viewport{0};
    sl::DLSSDOptions options;
    SeSlSize input{}, output{};
    PFun_slInit *init{};
    PFun_slShutdown *shutdown{};
    PFun_slSetVulkanInfo *set_vulkan{};
    PFun_slIsFeatureSupported *supported{};
    PFun_slGetFeatureFunction *get_function{};
    PFun_slGetNewFrameToken *get_token{};
    PFun_slSetConstants *set_constants{};
    PFun_slEvaluateFeature *evaluate{};
    PFun_slFreeResources *free_resources{};
    PFun_slDLSSDSetOptions *set_options{};
    PFun_slDLSSDGetOptimalSettings *optimal{};

    const DWORD owner_thread{GetCurrentThreadId()};
    RrContext *const callback_owner{this};
    void *logger{};
    bool attached{}, evaluating{}, logged_error{};
    char error_text[1024]{};

    int32_t fail(const char *message, int32_t code = -1) {
        std::snprintf(error_text, sizeof(error_text), "%s (%d)", message, code);
        return code;
    }

    int32_t check(sl::Result result, const char *operation) {
        return result == sl::Result::eOk ? 0 : fail(operation, static_cast<int32_t>(result));
    }

    ~RrContext() {
        if (logger)
            rr_unbind_logger(logger);
        if (module)
            FreeLibrary(module);
    }
};

extern "C" void rr_log(RrContext *ctx, int32_t type, const char *message) {
    if (ctx->owner_thread == GetCurrentThreadId() && ctx->evaluating &&
        type == static_cast<int32_t>(sl::LogType::eError)) {
        ctx->logged_error = true;
        std::snprintf(ctx->error_text, sizeof(ctx->error_text), "Streamline: %s",
                      message ? message : "error");
    }
}

namespace {
template <typename T> bool symbol(HMODULE module, const char *name, T *&function) {
    function = reinterpret_cast<T *>(GetProcAddress(module, name));
    return function != nullptr;
}

bool module_directory(std::wstring &result) {
    HMODULE module{};
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            reinterpret_cast<LPCWSTR>(&rr_new), &module))
        return false;
    wchar_t path[32768];
    DWORD count = GetModuleFileNameW(module, path, static_cast<DWORD>(std::size(path)));
    if (!count || count >= std::size(path))
        return false;
    result.assign(path, count);
    auto separator = result.find_last_of(L"\\/");
    if (separator == std::wstring::npos)
        return false;
    result.resize(separator);
    return true;
}

int32_t initialize(RrContext &ctx, bool interposed, const SeSlApplication &application,
                   const wchar_t *directory) {
    if (directory)
        ctx.directory = directory;
    else if (!module_directory(ctx.directory))
        return ctx.fail("Cannot find Streamline bridge module directory");
    ctx.interposer_path = ctx.directory + L"\\sl.interposer.dll";
    ctx.module = LoadLibraryExW(ctx.interposer_path.c_str(), nullptr,
                                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!ctx.module)
        return ctx.fail("Cannot load bundled sl.interposer.dll", -3);
#define LOAD(member, name)                                                                         \
    if (!symbol(ctx.module, #name, ctx.member))                                                    \
    return ctx.fail("Missing Streamline export " #name)
    LOAD(init, slInit);
    LOAD(shutdown, slShutdown);
    LOAD(set_vulkan, slSetVulkanInfo);
    LOAD(supported, slIsFeatureSupported);
    LOAD(get_function, slGetFeatureFunction);
    LOAD(get_token, slGetNewFrameToken);
    LOAD(set_constants, slSetConstants);
    LOAD(evaluate, slEvaluateFeature);
    LOAD(free_resources, slFreeResources);
#undef LOAD
    sl::Preferences preferences;
    ctx.plugin_path = ctx.directory.c_str();
    preferences.pathsToPlugins = &ctx.plugin_path;
    preferences.numPathsToPlugins = 1;
    const sl::Feature feature = sl::kFeatureDLSS_RR;
    preferences.featuresToLoad = &feature;
    preferences.numFeaturesToLoad = 1;
    preferences.flags = sl::PreferenceFlags::eDisableCLStateTracking |
                        sl::PreferenceFlags::eDisableDebugText |
                        sl::PreferenceFlags::eUseFrameBasedResourceTagging;
    if (!interposed)
        preferences.flags |= sl::PreferenceFlags::eUseManualHooking;
    preferences.engine = sl::EngineType::eCustom;
    ctx.engine_version = application.engine_version;
    ctx.project_id = application.project_id;
    preferences.engineVersion = ctx.engine_version.c_str();
    preferences.projectId = ctx.project_id.c_str();
    preferences.renderAPI = sl::RenderAPI::eVulkan;
    ctx.logger = rr_bind_logger(&ctx.callback_owner, &preferences.logMessageCallback);
    if (!ctx.logger)
        return ctx.fail("Cannot bind Streamline log callback");
    int32_t result = ctx.check(ctx.init(preferences, sl::kSDKVersion), "slInit");
    if (!result) {
        ctx.initialized = true;
        ctx.interposed = interposed;
    }
    return result;
}

template <typename T> int32_t feature_function(RrContext &ctx, const char *name, T *&function) {
    void *address{};
    const auto result = ctx.get_function(sl::kFeatureDLSS_RR, name, address);
    function = reinterpret_cast<T *>(address);
    if (const auto error = ctx.check(result, name))
        return error;
    return function ? 0 : ctx.fail(name);
}

void copy_matrix(sl::float4x4 &destination, const float *source) {
    std::memcpy(&destination, source, sizeof(destination));
}

void identity(sl::float4x4 &destination) {
    for (uint32_t row = 0; row < 4; ++row)
        for (uint32_t col = 0; col < 4; ++col)
            (&destination[row].x)[col] = row == col ? 1.0f : 0.0f;
}

sl::DLSSDOptions make_options(uint32_t width, uint32_t height, sl::DLSSMode mode) {
    sl::DLSSDOptions options;
    options.mode = mode;
    options.outputWidth = width;
    options.outputHeight = height;
    options.normalRoughnessMode = sl::DLSSDNormalRoughnessMode::ePacked;
    options.colorBuffersHDR = sl::Boolean::eTrue;
    options.alphaUpscalingEnabled = sl::Boolean::eFalse;
    options.dlaaPreset = options.qualityPreset = options.balancedPreset =
        options.performancePreset = options.ultraPerformancePreset = options.ultraQualityPreset =
            sl::DLSSDPreset::ePresetF;
    identity(options.worldToCameraView);
    identity(options.cameraViewToWorld);
    return options;
}

bool absent(const SeSlImage &image) {
    const SeSlImage empty{};
    return std::memcmp(&image, &empty, sizeof(image)) == 0;
}

bool quality_mode(uint32_t quality, sl::DLSSMode &mode) {
    switch (quality) {
    case SE_SL_DLAA:
        mode = sl::DLSSMode::eDLAA;
        break;
    case SE_SL_QUALITY:
        mode = sl::DLSSMode::eMaxQuality;
        break;
    case SE_SL_BALANCED:
        mode = sl::DLSSMode::eBalanced;
        break;
    case SE_SL_PERFORMANCE:
        mode = sl::DLSSMode::eMaxPerformance;
        break;
    case SE_SL_ULTRA_PERFORMANCE:
        mode = sl::DLSSMode::eUltraPerformance;
        break;
    default:
        return false;
    }
    return true;
}

bool valid_frame(const RrContext &ctx, const SeSlFrame &frame) {
    if (!frame.command || frame.reset > 1)
        return false;
    constexpr size_t count = (offsetof(SeSlFrame, images) - offsetof(SeSlFrame, jitter)) / 4;
    const auto *values = reinterpret_cast<const char *>(&frame) + offsetof(SeSlFrame, jitter);
    for (size_t index = 0; index < count; ++index) {
        float value;
        std::memcpy(&value, values + index * 4, 4);
        if (!std::isfinite(value))
            return false;
    }
    if (frame.near_plane <= 0 || frame.far_plane <= frame.near_plane || frame.fov <= 0 ||
        frame.fov >= 3.141593f || frame.aspect <= 0)
        return false;
    constexpr uint32_t formats[] = {VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R32_SFLOAT,
                                    VK_FORMAT_R16G16_SFLOAT,       VK_FORMAT_R16G16B16A16_SFLOAT,
                                    VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R16G16B16A16_SFLOAT,
                                    VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R32_SFLOAT,
                                    VK_FORMAT_R16G16_SFLOAT,       VK_FORMAT_R16G16B16A16_SFLOAT};
    for (uint32_t index = 0; index < SE_SL_IMAGE_COUNT; ++index) {
        if ((index == SE_SL_SPECULAR_HIT_DISTANCE || index == SE_SL_REFLECTED_ALBEDO) &&
            absent(frame.images[index]))
            continue;
        const auto &image = frame.images[index];
        const auto size = index == SE_SL_OUTPUT ? ctx.output : ctx.input;
        const bool fullPrecisionAlbedo =
            index == SE_SL_REFLECTED_ALBEDO && image.format == VK_FORMAT_R32G32B32A32_SFLOAT;
        const bool fullPrecisionMotion =
            (index == SE_SL_MOTION || index == SE_SL_SPECULAR_MOTION) &&
            image.format == VK_FORMAT_R32G32_SFLOAT;
        if (!image.image || !image.view || image.width != size.width ||
            image.height != size.height ||
            (image.format != formats[index] && !fullPrecisionMotion && !fullPrecisionAlbedo) ||
            image.layout != VK_IMAGE_LAYOUT_GENERAL || image.reserved ||
            !(image.usage & VK_IMAGE_USAGE_SAMPLED_BIT) ||
            !(image.usage & VK_IMAGE_USAGE_STORAGE_BIT))
            return false;
        if (index != SE_SL_OUTPUT && image.image == frame.images[SE_SL_OUTPUT].image)
            return false;
    }
    return true;
}

sl::Constants make_constants(const SeSlFrame &frame, SeSlSize size) {
    sl::Constants constants;
    copy_matrix(constants.cameraViewToClip, frame.view_to_clip);
    copy_matrix(constants.clipToCameraView, frame.clip_to_view);
    copy_matrix(constants.clipToPrevClip, frame.clip_to_previous);
    copy_matrix(constants.prevClipToClip, frame.previous_to_clip);
    identity(constants.clipToLensClip);
    constants.jitterOffset = {frame.jitter[0], frame.jitter[1]};
    constants.mvecScale = {1.0f / size.width, 1.0f / size.height};
    constants.cameraPinholeOffset = {0, 0};
    constants.cameraPos = {frame.position[0], frame.position[1], frame.position[2]};
    constants.cameraUp = {frame.up[0], frame.up[1], frame.up[2]};
    constants.cameraRight = {frame.right[0], frame.right[1], frame.right[2]};
    constants.cameraFwd = {frame.forward[0], frame.forward[1], frame.forward[2]};
    constants.cameraNear = frame.near_plane;
    constants.cameraFar = frame.far_plane;
    constants.cameraFOV = frame.fov;
    constants.cameraAspectRatio = frame.aspect;
    constants.depthInverted = sl::Boolean::eFalse;
    constants.cameraMotionIncluded = sl::Boolean::eTrue;
    constants.motionVectors3D = sl::Boolean::eFalse;
    constants.motionVectorsJittered = sl::Boolean::eFalse;
    constants.motionVectorsDilated = sl::Boolean::eFalse;
    constants.orthographicProjection = sl::Boolean::eFalse;
    constants.reset = frame.reset ? sl::Boolean::eTrue : sl::Boolean::eFalse;
    return constants;
}

sl::Resource make_resource(const SeSlImage &image) {
    sl::Resource resource;
    resource.type = sl::ResourceType::eTex2d;
    resource.native = reinterpret_cast<void *>(image.image);
    resource.view = reinterpret_cast<void *>(image.view);
    resource.memory = reinterpret_cast<void *>(image.memory);
    resource.state = image.layout;
    resource.width = image.width;
    resource.height = image.height;
    resource.nativeFormat = image.format;
    resource.mipLevels = resource.arrayLayers = 1;
    resource.flags = 0;
    resource.usage = image.usage;
    return resource;
}
} // namespace

extern "C" RrContext *rr_new() try { return new RrContext(); } catch (...) {
    return nullptr;
}

extern "C" const char *rr_error(const RrContext *ctx) {
    return ctx->error_text;
}

extern "C" int32_t rr_initialize(RrContext *ctx, const SeSlApplication *application, bool early,
                                 const wchar_t *directory) try {
    if (!*application->engine_version || !*application->project_id)
        return ctx->fail("Empty Streamline application identity");
    return initialize(*ctx, early, *application, directory);
} catch (...) {
    return ctx->fail("Exception during Streamline initialization", -4);
}

extern "C" const wchar_t *rr_interposer_path(const RrContext *ctx) {
    return ctx->interposed ? ctx->interposer_path.c_str() : nullptr;
}

extern "C" int32_t rr_attach(RrContext *ctx, const SeSlInit *init) try {
    if (ctx->attached || !init->device || !init->instance || !init->physical_device)
        return ctx->fail("Invalid Vulkan device or RR already attached");
    int32_t result;
    sl::AdapterInfo adapter;
    adapter.vkPhysicalDevice = reinterpret_cast<void *>(init->physical_device);
    if ((result = ctx->check(ctx->supported(sl::kFeatureDLSS_RR, adapter), "DLSS RR unsupported")))
        return result;
    sl::VulkanInfo info;
    info.instance = reinterpret_cast<VkInstance>(init->instance);
    info.physicalDevice = reinterpret_cast<VkPhysicalDevice>(init->physical_device);
    info.device = reinterpret_cast<VkDevice>(init->device);
    info.graphicsQueueFamily = info.computeQueueFamily = init->queue_family;
    info.graphicsQueueIndex = info.computeQueueIndex = init->queue_index;
    // SDK 此接口只供 manual hooking；proxy 的 vkCreateDevice 已初始化 plugin。
    if (!ctx->interposed && (result = ctx->check(ctx->set_vulkan(info), "slSetVulkanInfo")))
        return result;
    if ((result = feature_function(*ctx, "slDLSSDSetOptions", ctx->set_options)) ||
        (result = feature_function(*ctx, "slDLSSDGetOptimalSettings", ctx->optimal)))
        return result;

    ctx->attached = true;
    return 0;
} catch (...) {
    return ctx->fail("Exception during Streamline attachment", -4);
}
extern "C" int32_t rr_configure(RrContext *context, uint32_t width, uint32_t height,
                                uint32_t quality, SeSlSize *size) try {
    if (!context->attached || !width || !height || !size)
        return context->fail("Invalid RR configuration");
    sl::DLSSMode mode;
    if (!quality_mode(quality, mode))
        return context->fail("Invalid RR quality mode");
    auto &ctx = *context;
    auto options = make_options(width, height, mode);
    sl::DLSSDOptimalSettings optimal;
    int32_t result = context->check(ctx.optimal(options, optimal), "slDLSSDGetOptimalSettings");
    if (result)
        return result;
    const SeSlSize input{optimal.optimalRenderWidth, optimal.optimalRenderHeight};
    if (!input.width || !input.height || input.width > width || input.height > height ||
        (mode == sl::DLSSMode::eDLAA && (input.width != width || input.height != height)))
        return context->fail("Invalid DLSS RR optimal input extent");
    if (ctx.evaluated) {
        if ((result = context->check(ctx.free_resources(sl::kFeatureDLSS_RR, ctx.viewport),
                                     "slFreeResources")))
            return result;
        ctx.evaluated = false;
    }
    ctx.configured = false;
    if ((result = context->check(ctx.set_options(ctx.viewport, options), "slDLSSDSetOptions")))
        return result;
    ctx.options = options;
    ctx.input = input;
    ctx.output = {width, height};
    ctx.configured = true;
    *size = ctx.input;
    return 0;
} catch (...) {
    return context->fail("Exception during Streamline configuration", -4);
}

extern "C" int32_t rr_evaluate(RrContext *context, const SeSlFrame *frame,
                               const SeSlImage *mask) try {
    if (!context->attached || !frame || !context->configured || !valid_frame(*context, *frame))
        return context->fail("Invalid RR frame resources or constants");
    auto &ctx = *context;
    copy_matrix(ctx.options.worldToCameraView, frame->world_to_view);
    if (mask && (!mask->image || !mask->view || mask->width != ctx.input.width ||
                 mask->height != ctx.input.height || mask->format != VK_FORMAT_R8_UNORM ||
                 mask->layout != VK_IMAGE_LAYOUT_GENERAL || mask->reserved ||
                 !(mask->usage & VK_IMAGE_USAGE_SAMPLED_BIT) ||
                 mask->image == frame->images[SE_SL_OUTPUT].image))
        return context->fail("Invalid RR disocclusion mask");
    copy_matrix(ctx.options.cameraViewToWorld, frame->view_to_world);
    int32_t result =
        context->check(ctx.set_options(ctx.viewport, ctx.options), "slDLSSDSetOptions");
    if (result)
        return result;
    sl::FrameToken *token{};
    if ((result = context->check(ctx.get_token(token, nullptr), "slGetNewFrameToken")))
        return result;
    if (!token)
        return context->fail("Streamline returned a null frame token");
    const auto constants = make_constants(*frame, ctx.input);
    if ((result =
             context->check(ctx.set_constants(constants, *token, ctx.viewport), "slSetConstants")))
        return result;
    constexpr sl::BufferType types[] = {sl::kBufferTypeScalingInputColor,
                                        sl::kBufferTypeLinearDepth,
                                        sl::kBufferTypeMotionVectors,
                                        sl::kBufferTypeNormalRoughness,
                                        sl::kBufferTypeAlbedo,
                                        sl::kBufferTypeSpecularAlbedo,
                                        sl::kBufferTypeScalingOutputColor,
                                        sl::kBufferTypeSpecularHitDistance,
                                        sl::kBufferTypeSpecularMotionVectors,
                                        sl::kBufferTypeReflectedAlbedo};
    std::array<sl::Resource, SE_SL_IMAGE_COUNT> resources;
    std::array<sl::ResourceTag, SE_SL_IMAGE_COUNT> tags;
    std::array<const sl::BaseStructure *, SE_SL_IMAGE_COUNT + 2> inputs{};
    inputs[0] = &ctx.viewport;
    uint32_t count = 1;
    for (uint32_t index = 0; index < SE_SL_IMAGE_COUNT; ++index) {
        if (index == SE_SL_SPECULAR_HIT_DISTANCE)
            continue;
        if (index == SE_SL_REFLECTED_ALBEDO && absent(frame->images[index]))
            continue;
        resources[index] = make_resource(frame->images[index]);
        const sl::Extent extent{0, 0, frame->images[index].width, frame->images[index].height};
        tags[index] = sl::ResourceTag(&resources[index], types[index],
                                      sl::ResourceLifecycle::eValidUntilEvaluate, &extent);
        inputs[count++] = &tags[index];
    }
    sl::Resource maskResource{};
    sl::ResourceTag maskTag{};
    if (mask) {
        maskResource = make_resource(*mask);
        const sl::Extent extent{0, 0, mask->width, mask->height};
        maskTag = sl::ResourceTag(&maskResource, sl::kBufferTypeDisocclusionMask,
                                  sl::ResourceLifecycle::eValidUntilEvaluate, &extent);
        inputs[count++] = &maskTag;
    }
    ctx.evaluated = true;
    context->evaluating = true;
    context->logged_error = false;
    sl::Result status;
    try {
        status = ctx.evaluate(sl::kFeatureDLSS_RR, *token, inputs.data(), count,
                              reinterpret_cast<sl::CommandBuffer *>(frame->command));
    } catch (...) {
        context->evaluating = false;
        return context->fail("SDK exception; command buffer must not be submitted", -100);
    }
    context->evaluating = false;
    if (status == sl::Result::eErrorExceptionHandler)
        return context->fail("SDK exception; command buffer must not be submitted", -100);
    if (status != sl::Result::eOk)
        return ctx.check(status, "slEvaluateFeature(DLSS RR)");
    // 2.14.1 plugin 不传递 NGX bool，必须检查同步错误回调。
    return context->logged_error ? -5 : 0;
} catch (...) {
    context->evaluating = false;
    return context->fail("SDK exception; command buffer must not be submitted", -100);
}

extern "C" int32_t rr_release(RrContext *ctx) try {
    if (ctx->evaluated) {
        const int result =
            ctx->check(ctx->free_resources(sl::kFeatureDLSS_RR, ctx->viewport), "slFreeResources");
        if (result)
            return result;
    }
    ctx->attached = ctx->evaluated = ctx->configured = false;
    return 0;
} catch (...) {
    return ctx->fail("Exception during Streamline resource release", -4);
}

extern "C" int32_t rr_shutdown(RrContext *ctx) try {
    if (ctx->attached)
        return ctx->fail("Release RR before shutting down Streamline");
    if (ctx->initialized) {
        if (const int result = ctx->check(ctx->shutdown(), "slShutdown"))
            return result;
        // early Vulkan 的 dispatch table 仍会在宿主随后销毁 device/instance 时调用代理模块。
        if (ctx->interposed)
            ctx->module = nullptr;
    }
    delete ctx;
    return 0;
} catch (...) {
    return ctx->fail("Exception during Streamline shutdown", -4);
}
