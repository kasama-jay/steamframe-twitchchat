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
    VROverlayHandle_t panel, dashboard, icon;
    TrackedDeviceIndex_t last_device;
    int last_hand, showing;
};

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

struct framevr *framevr_open(const char *library, const char *manifest, unsigned w, unsigned h) {
    struct framevr *vr = calloc(1, sizeof(*vr));
    if (!vr) return NULL;
    vr->last_hand = -1;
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
    struct VR_IVRApplications_FnTable *apps = (void *)interface(get, IVRApplications_Version);
    if (!vr->system || !vr->overlay || !apps) goto fail;
    EVRApplicationError app_error = apps->AddApplicationManifest((char *)manifest, false);
    if (!app_error || (app_error == EVRApplicationError_VRApplicationError_AppKeyAlreadyExists && apps->IsApplicationInstalled((char *)app_key)))
        app_error = apps->IdentifyApplication((uint32_t)getpid(), (char *)app_key);
    if (app_error) { fprintf(stderr, "OpenVR manifest/identity: %d\n", app_error); goto fail; }

    struct VR_IVROverlay_FnTable *o = vr->overlay;
    if (check(vr, o->CreateOverlay("dev.kasama.steamframe-twitchchat.wrist", "Twitch Chat Wrist", &vr->panel), "CreateOverlay") ||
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

int framevr_pin(struct framevr *vr, int hand, int visible) {
    TrackedDeviceIndex_t device = k_unTrackedDeviceIndexInvalid;
    if (visible) {
        device = vr->system->GetTrackedDeviceIndexForControllerRole(hand == 0
            ? ETrackedControllerRole_TrackedControllerRole_LeftHand : ETrackedControllerRole_TrackedControllerRole_RightHand);
        if (device < k_unMaxTrackedDeviceCount) {
            TrackedDevicePose_t poses[k_unMaxTrackedDeviceCount];
            vr->system->GetDeviceToAbsoluteTrackingPose(ETrackingUniverseOrigin_TrackingUniverseStanding, 0, poses, k_unMaxTrackedDeviceCount);
            visible = poses[device].bDeviceIsConnected && poses[device].bPoseIsValid;
        } else visible = 0;
    }
    if (!visible) {
        vr->last_hand = -1;
        if (!vr->showing) return 0;
        int error = check(vr, vr->overlay->HideOverlay(vr->panel), "Hide wrist panel");
        if (!error) vr->showing = 0;
        return error;
    }
    if (vr->last_hand != hand || vr->last_device != device) {
        // Starting offsets for the Frame controller grip pose; tune on hardware.
        // Rotate -55 degrees about local X and +/-20 degrees about Y.
        const float sy = hand == 0 ? 0.342020f : -0.342020f;
        const float cy = 0.939693f, sx = -0.819152f, cx = 0.573576f;
        HmdMatrix34_t pose = {{{cy, sy * sx, sy * cx, 0},
                               {0, cx, -sx, 0.10f},
                               {-sy, cy * sx, cy * cx, -0.15f}}};
        int error = check(vr, vr->overlay->SetOverlayTransformTrackedDeviceRelative(vr->panel, device, &pose), "Pin wrist panel");
        if (error) return error;
        vr->last_hand = hand;
        vr->last_device = device;
        fprintf(stderr, "Wrist panel attached to %s controller (device %u)\n", hand ? "right" : "left", device);
    }
    if (vr->showing) return 0;
    int error = check(vr, vr->overlay->ShowOverlay(vr->panel), "Show wrist panel");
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
        case EVREventType_VREvent_KeyboardDone: return 3;
        case EVREventType_VREvent_KeyboardClosed: return 4;
        }
    }
    return 0;
}

int framevr_keyboard(struct framevr *vr, char *existing) {
    return check(vr, vr->overlay->ShowKeyboardForOverlay(vr->dashboard,
        EGamepadTextInputMode_k_EGamepadTextInputModeNormal,
        EGamepadTextInputLineMode_k_EGamepadTextInputLineModeSingleLine,
        0, "Twitch channel login", 25, existing, 0), "Open SteamVR keyboard");
}

void framevr_read_keyboard(struct framevr *vr, char *out, unsigned length) {
    vr->overlay->GetKeyboardText(out, length);
}
