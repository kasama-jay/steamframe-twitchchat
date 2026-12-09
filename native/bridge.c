#include "openvr_capi.h"
#include <dlfcn.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

// Keep all Valve enum, function table, and packed event layout details on
// this side of the ABI. Rust owns app state, pixel buffers, and the event loop.
struct framevr {
    void *lib;
    void (*shutdown)(void);
    struct VR_IVRSystem_FnTable *system;
    struct VR_IVROverlay_FnTable *overlay;
    struct VR_IVRCompositor_FnTable *compositor;
    VROverlayHandle_t panel, dashboard, icon;
    TrackedDeviceIndex_t last_device;
    int last_anchor, last_x_cm, last_y_cm, showing;
};

// Keep this mapping in sync with the Rust Anchor enum.
enum { ANCHOR_LEFT = 0, ANCHOR_RIGHT = 1, ANCHOR_HEAD = 2 };

static const char app_key[] = "dev.kasama.steamframe-twitchchat";
static volatile sig_atomic_t stopping;
static void stop(int sig) { (void)sig; stopping = 1; }

void framevr_close(struct framevr *vr) {
    if (vr->overlay) {
        if (vr->dashboard) vr->overlay->DestroyOverlay(vr->dashboard);
        if (vr->icon) vr->overlay->DestroyOverlay(vr->icon);
        if (vr->panel) vr->overlay->DestroyOverlay(vr->panel);
    }
    if (vr->shutdown) vr->shutdown();
    if (vr->lib) dlclose(vr->lib);
    free(vr);
}

static void *interface(void *(*get)(const char *, EVRInitError *), const char *version) {
    char name[128];
    EVRInitError error = EVRInitError_VRInitError_None;
    snprintf(name, sizeof(name), "FnTable:%s", version);
    void *api = get(name, &error);
    if (error) fprintf(stderr, "OpenVR interface %s: %d\n", name, error);
    return error ? 0 : api;
}

static int check(struct framevr *vr, EVROverlayError error, const char *op) {
    if (error) {
        const char *name = vr->overlay->GetOverlayErrorNameFromEnum(error);
        fprintf(stderr, "%s: %s (%d)\n", op, name ? name : "OpenVR error", error);
    }
    return error;
}

struct framevr *framevr_open(const char *library, const char *manifest, const char *registry, unsigned w, unsigned h) {
    // The Valve 64 KiB-aligned ARM64 client defaults to a build machine path.
    // Use the SteamOS user's real registry if no explicit override was supplied.
    // Called before the Rust app starts any worker threads or loads OpenVR.
    const char *override = getenv("VR_PATHREG_OVERRIDE");
    if ((!override || !*override) && access(registry, R_OK) == 0) {
        if (setenv("VR_PATHREG_OVERRIDE", registry, 1) != 0) {
            perror("Set OpenVR path registry");
            return NULL;
        }
    }
    struct framevr *vr = calloc(1, sizeof(*vr));
    if (!vr) return NULL;
    vr->last_anchor = -1;
    vr->lib = dlopen(library, RTLD_NOW | RTLD_LOCAL);
    if (!vr->lib) { fprintf(stderr, "OpenVR load: %s\n", dlerror()); goto fail; }
    uint32_t (*init)(EVRInitError *, EVRApplicationType, const char *) = dlsym(vr->lib, "VR_InitInternal2");
    void *(*get)(const char *, EVRInitError *) = dlsym(vr->lib, "VR_GetGenericInterface");
    void (*shutdown)(void) = dlsym(vr->lib, "VR_ShutdownInternal");
    const char *(*describe)(EVRInitError) = dlsym(vr->lib, "VR_GetVRInitErrorAsEnglishDescription");
    if (!init || !get || !shutdown) { fprintf(stderr, "Missing OpenVR exports\n"); goto fail; }
    EVRInitError error = EVRInitError_VRInitError_None;
    init(&error, EVRApplicationType_VRApplication_Overlay, NULL);
    if (error) {
        fprintf(stderr, "OpenVR init: %s (%d)\n", describe ? describe(error) : "failed", error);
        goto fail;
    }
    vr->shutdown = shutdown;
    vr->system = (void *)interface(get, IVRSystem_Version);
    vr->overlay = (void *)interface(get, IVROverlay_Version);
    vr->compositor = (void *)interface(get, IVRCompositor_Version);
    struct VR_IVRApplications_FnTable *apps = (void *)interface(get, IVRApplications_Version);
    if (!vr->system || !vr->overlay || !apps) goto fail;
    EVRApplicationError app_error = apps->AddApplicationManifest((char *)manifest, false);
    if (!app_error || (app_error == EVRApplicationError_VRApplicationError_AppKeyAlreadyExists && apps->IsApplicationInstalled((char *)app_key)))
        app_error = apps->IdentifyApplication((uint32_t)getpid(), (char *)app_key);
    if (app_error) { fprintf(stderr, "OpenVR manifest/identity: %d\n", app_error); goto fail; }

    struct VR_IVROverlay_FnTable *o = vr->overlay;
    if (check(vr, o->CreateOverlay("dev.kasama.steamframe-twitchchat.wrist", "Twitch Chat Panel", &vr->panel), "CreateOverlay") ||
        check(vr, o->SetOverlayWidthInMeters(vr->panel, 0.22f), "Set panel width") ||
        check(vr, o->SetOverlayFlag(vr->panel, VROverlayFlags_IgnoreTextureAlpha, false), "Honor texture alpha") ||
        check(vr, o->SetOverlayFlag(vr->panel, VROverlayFlags_IsPremultiplied, false), "Set straight alpha") ||
        check(vr, o->SetOverlayInputMethod(vr->panel, VROverlayInputMethod_None), "Disable panel input") ||
        check(vr, o->CreateDashboardOverlay("dev.kasama.steamframe-twitchchat.settings", "Twitch Chat", &vr->dashboard, &vr->icon), "CreateDashboardOverlay")) goto fail;
    HmdVector2_t scale = {{(float)w, (float)h}};
    if (check(vr, o->SetOverlayMouseScale(vr->dashboard, &scale), "Set dashboard mouse scale") ||
        check(vr, o->SetOverlayInputMethod(vr->dashboard, VROverlayInputMethod_Mouse), "Enable dashboard mouse")) goto fail;
    struct sigaction action = {.sa_handler = stop};
    sigemptyset(&action.sa_mask);
    sigaction(SIGINT, &action, NULL);
    sigaction(SIGTERM, &action, NULL);
    fprintf(stderr, "SteamVR overlay registered: %s\n", app_key);
    return vr;
fail:
    framevr_close(vr);
    return NULL;
}

int framevr_draw(struct framevr *vr, int target, uint8_t *pixels, unsigned w, unsigned h) {
    VROverlayHandle_t overlay = target == 0 ? vr->panel : target == 1 ? vr->dashboard : vr->icon;
    return check(vr, vr->overlay->SetOverlayRaw(overlay, pixels, w, h, 4), "SetOverlayRaw");
}

int framevr_pin(struct framevr *vr, int anchor, int x_cm, int y_cm, int visible) {
    TrackedDeviceIndex_t device = k_unTrackedDeviceIndexInvalid;
    if (visible) {
        device = anchor == ANCHOR_HEAD ? k_unTrackedDeviceIndex_Hmd
            : vr->system->GetTrackedDeviceIndexForControllerRole(anchor == ANCHOR_LEFT
                ? ETrackedControllerRole_TrackedControllerRole_LeftHand : ETrackedControllerRole_TrackedControllerRole_RightHand);
        if (device < k_unMaxTrackedDeviceCount) {
            TrackedDevicePose_t poses[k_unMaxTrackedDeviceCount];
            vr->system->GetDeviceToAbsoluteTrackingPose(ETrackingUniverseOrigin_TrackingUniverseStanding, 0, poses, k_unMaxTrackedDeviceCount);
            visible = poses[device].bDeviceIsConnected && poses[device].bPoseIsValid;
        } else visible = 0;
    }
    if (!visible) {
        vr->last_anchor = -1;
        if (!vr->showing) return 0;
        int error = check(vr, vr->overlay->HideOverlay(vr->panel), "Hide chat panel");
        if (!error) vr->showing = 0;
        return error;
    }
    const int changed_device = vr->last_anchor != anchor || vr->last_device != device;
    if (changed_device || vr->last_x_cm != x_cm || vr->last_y_cm != y_cm) {
        const bool head = anchor == ANCHOR_HEAD;
        const float x = x_cm * 0.01f, y = y_cm * 0.01f;
        // Use the headset's axes in head mode and the controller's grip axes otherwise.
        // Start below eye level in head mode and keep the existing hand calibration.
        const float sy = anchor == ANCHOR_LEFT ? 0.342020f : -0.342020f;
        const float cy = 0.939693f, sx = -0.819152f, cx = 0.573576f;
        HmdMatrix34_t pose = head
            ? (HmdMatrix34_t){{{1, 0, 0, x}, {0, 1, 0, y - 0.23f}, {0, 0, 1, -0.80f}}}
            : (HmdMatrix34_t){{{cy, sy * sx, sy * cx, x}, {0, cx, -sx, y + 0.10f}, {-sy, cy * sx, cy * cx, -0.15f}}};
        // The headset panel sits farther away, so make it wider to keep text legible.
        if (vr->last_anchor != anchor) {
            int error = check(vr, vr->overlay->SetOverlayWidthInMeters(vr->panel, head ? 0.44f : 0.22f), "Set panel width");
            if (error) return error;
        }
        int error = check(vr, vr->overlay->SetOverlayTransformTrackedDeviceRelative(vr->panel, device, &pose), "Pin chat panel");
        if (error) return error;
        vr->last_anchor = anchor;
        vr->last_device = device;
        vr->last_x_cm = x_cm;
        vr->last_y_cm = y_cm;
        if (changed_device) {
            const char *label = head ? "head" : anchor == ANCHOR_LEFT ? "left controller" : "right controller";
            fprintf(stderr, "Chat panel attached to %s (device %u)\n", label, device);
        }
    }
    if (vr->showing) return 0;
    int error = check(vr, vr->overlay->ShowOverlay(vr->panel), "Show chat panel");
    if (!error) vr->showing = 1;
    return error;
}

int framevr_poll(struct framevr *vr, float *x, float *y) {
    if (stopping) return 1;
    struct VREvent_t event;
    for (int i = 0; i < 64 && vr->system->PollNextEvent(&event, sizeof(event)); ++i) {
        if (event.eventType == EVREventType_VREvent_Quit) {
            vr->system->AcknowledgeQuit_Exiting();
            return 1;
        }
    }
    for (int i = 0; i < 64 && vr->overlay->PollNextOverlayEvent(vr->dashboard, &event, sizeof(event)); ++i) {
        switch (event.eventType) {
        case EVREventType_VREvent_MouseButtonDown:
            if (event.data.mouse.button != EVRMouseButton_VRMouseButton_Left) break;
            *x = event.data.mouse.x;
            *y = event.data.mouse.y;
            return 2;
        default: break;
        }
    }
    return 0;
}

// Vulkan is optional. SteamVR reports the extension lists and GPU that a
// Vulkan overlay must use; the application owns the Vulkan resources.
unsigned framevr_vk_extensions(struct framevr *vr, uint64_t physical, char *out, unsigned len) {
    if (!vr->compositor) return 0;
    return physical ? vr->compositor->GetVulkanDeviceExtensionsRequired((struct VkPhysicalDevice_T *)(uintptr_t)physical, out, len)
                    : vr->compositor->GetVulkanInstanceExtensionsRequired(out, len);
}

uint64_t framevr_vk_output(struct framevr *vr, uint64_t instance) {
    uint64_t device = 0;
    if (vr->compositor)
        vr->system->GetOutputDevice(&device, ETextureType_TextureType_Vulkan, (struct VkInstance_T *)(uintptr_t)instance);
    return device;
}

struct framevr_texture {
    uint64_t image, device, physical, instance, queue;
    uint32_t family, width, height, format;
};

int framevr_vk_submit(struct framevr *vr, const struct framevr_texture *src) {
    VRVulkanTextureData_t data = {
        .m_nImage = src->image,
        .m_pDevice = (struct VkDevice_T *)(uintptr_t)src->device,
        .m_pPhysicalDevice = (struct VkPhysicalDevice_T *)(uintptr_t)src->physical,
        .m_pInstance = (struct VkInstance_T *)(uintptr_t)src->instance,
        .m_pQueue = (struct VkQueue_T *)(uintptr_t)src->queue,
        .m_nQueueFamilyIndex = src->family,
        .m_nWidth = src->width,
        .m_nHeight = src->height,
        .m_nFormat = src->format,
        .m_nSampleCount = 1,
    };
    Texture_t texture = { &data, ETextureType_TextureType_Vulkan, EColorSpace_ColorSpace_Gamma };
    return check(vr, vr->overlay->SetOverlayTexture(vr->panel, &texture), "Submit Vulkan chat texture");
}

int framevr_clear_chat(struct framevr *vr) {
    return check(vr, vr->overlay->ClearOverlayTexture(vr->panel), "Clear chat texture");
}
