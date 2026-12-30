/*
 * VoiceKey for macOS — MicYou native plugin (utility).
 * Polls host audio input level every 50 ms; on speech, injects the trigger
 * key at the HID event tap (CGEventPost kCGHIDEventTap) so IMEs that listen
 * at the HID layer (e.g. Doubao voice input) see it. osascript/session-layer
 * injection does NOT reach them.
 *
 * mode=toggle (default, Doubao 免按模式): tap key once on speech start,
 *         tap again after silence timeout.
 * mode=hold   (长按模式): key down on speech start, key up on silence.
 */
#include <string.h>
#include <stdio.h>
#include <stdlib.h>
#include <ctype.h>
#include <time.h>
#include <unistd.h>
#include <CoreGraphics/CoreGraphics.h>
#include "micyou_plugin_abi.h"

#define PLUGIN_ID "dev.zephyr.voicekey-mac"
#define PLUGIN_VERSION "0.1.1"
static mpl_host_api_t g_host;
static uint64_t g_interval_id = 0;

static struct {
    int enabled; char keys[64]; char mode[16];
    float threshold; uint32_t silence_ms, min_hold_ms, max_hold_ms,
             start_delay_ms, cooldown_ms;
    int only_when_streaming;
} g_cfg;

static struct {
    int active;            /* currently in a voice session */
    int have_start;
    uint64_t start_tick, below_since, last_release_tick;
    float last_level; int streaming, muted;
} g_st;

static uint64_t now_ms(void) {
    struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}
static void log_info(const char *m) { if (g_host.log) g_host.log(g_host.ctx, MPL_LOG_INFO, m); }

/* ---- bare-JSON config readers (host returns raw JSON value) ---- */
static int read_raw(const char *key, char *buf, uint32_t cap) {
    if (!g_host.get_config) return 0;
    uint32_t sz = cap; buf[0] = 0;
    if (g_host.get_config(g_host.ctx, key, buf, &sz) != MPL_OK) return 0;
    buf[sz < cap ? sz : cap - 1] = 0; return 1;
}
static double cfg_num(const char *k, double d) {
    char b[128]; if (!read_raw(k, b, sizeof b)) return d;
    char *e; double v = strtod(b, &e); return e == b ? d : v;
}
static int cfg_bool(const char *k, int d) {
    char b[64]; if (!read_raw(k, b, sizeof b)) return d;
    while (*b && isspace((unsigned char)*b)) memmove(b, b + 1, strlen(b));
    if (b[0] == 't') return 1; if (b[0] == 'f') return 0; return d;
}
static void cfg_str(const char *k, char *out, size_t n, const char *d) {
    char b[256];
    if (!read_raw(k, b, sizeof b) || b[0] != '"') { strncpy(out, d, n - 1); out[n-1]=0; return; }
    size_t i = 0; const char *p = b + 1;
    while (*p && *p != '"' && i + 1 < n) { if (*p == '\\' && p[1]) p++; out[i++] = *p++; }
    out[i] = 0; if (!i) { strncpy(out, d, n - 1); out[n-1]=0; }
}
static void load_config(void) {
    g_cfg.enabled = cfg_bool("enabled", 1);
    cfg_str("keys", g_cfg.keys, sizeof g_cfg.keys, "right_option");
    cfg_str("mode", g_cfg.mode, sizeof g_cfg.mode, "toggle");
    g_cfg.threshold = (float)cfg_num("threshold", 0.015);
    g_cfg.silence_ms = (uint32_t)cfg_num("silenceMs", 1200);
    g_cfg.min_hold_ms = (uint32_t)cfg_num("minHoldMs", 800);
    g_cfg.max_hold_ms = (uint32_t)cfg_num("maxHoldMs", 60000);
    g_cfg.start_delay_ms = (uint32_t)cfg_num("startDelayMs", 120);
    g_cfg.cooldown_ms = (uint32_t)cfg_num("cooldownMs", 800);
    g_cfg.only_when_streaming = cfg_bool("onlyWhenStreaming", 1);
}

/* ---- key name -> macOS virtual keycode ---- */
static int key_code_of(const char *t) {
    if (!strcmp(t,"right_option")||!strcmp(t,"roption")) return 61;
    if (!strcmp(t,"left_option")||!strcmp(t,"option")||!strcmp(t,"alt")) return 58;
    if (!strcmp(t,"right_command")||!strcmp(t,"rcmd")) return 54;
    if (!strcmp(t,"left_command")||!strcmp(t,"command")||!strcmp(t,"cmd")) return 55;
    if (!strcmp(t,"right_control")) return 62;
    if (!strcmp(t,"left_control")||!strcmp(t,"control")||!strcmp(t,"ctrl")) return 59;
    if (!strcmp(t,"right_shift")) return 60;
    if (!strcmp(t,"left_shift")||!strcmp(t,"shift")) return 56;
    if (!strcmp(t,"fn")||!strcmp(t,"globe")) return 63;
    if (!strcmp(t,"space")) return 49;
    if (t[0]=='f' && isdigit((unsigned char)t[1])) {
        static const int f[13] = {0,122,120,99,118,96,97,98,100,101,109,103,111};
        int n = atoi(t+1); if (n>=1 && n<=12) return f[n];
    }
    return -1;
}
static CGEventFlags flags_for(int code) {
    switch (code) {
        case 61: case 58: return kCGEventFlagMaskAlternate;
        case 54: case 55: return kCGEventFlagMaskCommand;
        case 62: case 59: return kCGEventFlagMaskControl;
        case 60: case 56: return kCGEventFlagMaskShift;
        case 63: return kCGEventFlagMaskSecondaryFn;
        default: return 0;
    }
}
static void post_key(int code, int down) {
    CGEventSourceRef src = CGEventSourceCreate(kCGEventSourceStateHIDSystemState);
    CGEventRef ev = CGEventCreateKeyboardEvent(src, (CGKeyCode)code, down);
    if (ev) {
        CGEventSetFlags(ev, down ? flags_for(code) : 0);
        CGEventPost(kCGHIDEventTap, ev);
        CFRelease(ev);
    }
    if (src) CFRelease(src);
}
static int trigger_code(void) { return key_code_of(g_cfg.keys); }
static void tap_key(void) { int c = trigger_code(); if (c < 0) return;
    post_key(c, 1); usleep(120000); post_key(c, 0); }

static void session_start(void) {
    g_st.active = 1; g_st.start_tick = now_ms(); g_st.below_since = 0;
    if (!strcmp(g_cfg.mode, "hold")) post_key(trigger_code(), 1); else tap_key();
    log_info("[VoiceKey-Mac] 检测到语音，已触发语音输入");
}
static void session_end(const char *why) {
    if (!g_st.active) return;
    g_st.active = 0; g_st.have_start = 0; g_st.below_since = 0;
    g_st.last_release_tick = now_ms();
    if (!strcmp(g_cfg.mode, "hold")) post_key(trigger_code(), 0); else tap_key();
    char m[160]; snprintf(m, sizeof m, "[VoiceKey-Mac] 已结束语音输入（%s）", why);
    log_info(m);
}

static void write_probe(void) {
    char j[320];
    snprintf(j, sizeof j,
        "{\"ok\":true,\"level\":%.6f,\"streaming\":%s,\"muted\":%s,"
        "\"state\":\"%s\",\"keys\":\"%s\",\"mode\":\"%s\"}",
        g_st.last_level, g_st.streaming?"true":"false", g_st.muted?"true":"false",
        g_st.active?"holding":"idle", g_cfg.keys, g_cfg.mode);
    if (g_host.set_config) g_host.set_config(g_host.ctx, "lastProbe", j);
}

static void poll_once(void) {
    static uint64_t last_cfg = 0;
    uint64_t now = now_ms();
    if (now - last_cfg > 2000) { load_config(); last_cfg = now; }
    if (!g_cfg.enabled) { if (g_st.active) session_end("disabled"); return; }
    if (!g_host.audio_state) return;
    char buf[512]; uint32_t len = sizeof buf; buf[0] = 0;
    if (g_host.audio_state(g_host.ctx, buf, &len) != MPL_OK) return;
    buf[len < sizeof buf ? len : sizeof buf - 1] = 0;

    float level = 0; int streaming = 0, muted = 0;
    const char *p;
    if ((p = strstr(buf, "\"inputLevel\"")) || (p = strstr(buf, "\"input_level\"")) ||
        (p = strstr(buf, "\"processedLevel\""))) {
        const char *colon = strchr(p, ':');
        if (colon) level = (float)strtod(colon + 1, NULL);
    }
    if ((p = strstr(buf, "\"streaming\""))) {
        const char *colon = strchr(p, ':');
        if (colon) { while (*++colon == ' ') {} streaming = !strncmp(colon, "true", 4); }
    }
    if ((p = strstr(buf, "\"muted\""))) {
        const char *colon = strchr(p, ':');
        if (colon) { while (*++colon == ' ') {} muted = !strncmp(colon, "true", 4); }
    }
    g_st.last_level = level; g_st.streaming = streaming; g_st.muted = muted;

    int active = level >= g_cfg.threshold;
    if (g_cfg.only_when_streaming && !streaming) active = 0;
    if (muted) active = 0;
    if (active) g_st.below_since = 0;

    int cooldown = g_cfg.cooldown_ms && (now - g_st.last_release_tick < g_cfg.cooldown_ms);
    if (active && !cooldown && !g_st.active) {
        if (!g_st.have_start) { g_st.have_start = 1; g_st.start_tick = now; }
        if (now - g_st.start_tick >= g_cfg.start_delay_ms) session_start();
    } else if (!active && g_st.active) {
        if (!g_st.below_since) g_st.below_since = now;
        if (now - g_st.below_since >= g_cfg.silence_ms &&
            now - g_st.start_tick >= g_cfg.min_hold_ms)
            session_end("静音超时");
    }
    if (!active && g_st.have_start && !g_st.active) g_st.have_start = 0;
    if (g_st.active && g_cfg.max_hold_ms && now - g_st.start_tick >= g_cfg.max_hold_ms)
        session_end("超过最长时长");
    static uint64_t last_probe = 0;
    if (now - last_probe >= 1000) { write_probe(); last_probe = now; }
}

MPL_EXPORT mpl_result_t micyou_plugin_handle_message(const char *source, const char *topic,
                                                     const uint8_t *payload, uint32_t payload_len) {
    (void)source; (void)payload; (void)payload_len;
    if (!topic) return MPL_ERR_INVALID_ARG;
    if (!strcmp(topic, "interval:tick")) { poll_once(); return MPL_OK; }
    if (!strcmp(topic, "config:changed")) { load_config(); return MPL_OK; }
    if (!strcmp(topic, "device_disconnected")) { session_end("device_disconnected"); return MPL_OK; }
    if (!strncmp(topic, "ui:", 3)) {
        if (!strcmp(topic + 3, "test")) {
            if (!strcmp(g_cfg.mode, "hold")) { post_key(trigger_code(),1); usleep(300000); post_key(trigger_code(),0); }
            else tap_key();
            return MPL_OK;
        }
        if (!strcmp(topic + 3, "probe")) { poll_once(); return MPL_OK; }
    }
    return MPL_ERR_NOT_IMPLEMENTED;
}

MPL_EXPORT const mpl_plugin_info_t *micyou_plugin_info(void) {
    static const mpl_plugin_info_t info = { MPL_ABI_VERSION, MPL_API_VERSION, PLUGIN_ID, PLUGIN_VERSION };
    return &info;
}
MPL_EXPORT mpl_result_t micyou_plugin_init(const mpl_host_api_t *host) {
    if (!host) return MPL_ERR_INVALID_ARG;
    g_host = *host;
    memset(&g_st, 0, sizeof g_st);
    strcpy(g_cfg.keys, "right_option"); strcpy(g_cfg.mode, "toggle");
    g_cfg.threshold = 0.015f; g_cfg.silence_ms = 1200; g_cfg.min_hold_ms = 800;
    g_cfg.max_hold_ms = 60000; g_cfg.start_delay_ms = 120; g_cfg.cooldown_ms = 800;
    g_cfg.enabled = 1; g_cfg.only_when_streaming = 1;
    load_config();
    char m[220];
    snprintf(m, sizeof m, "VoiceKey-Mac 已启动：按键=%s 模式=%s 阈值=%.3f 静音判定=%ums",
             g_cfg.keys, g_cfg.mode, g_cfg.threshold, g_cfg.silence_ms);
    log_info(m);
    if (g_host.set_interval) g_host.set_interval(g_host.ctx, 50, "poll", &g_interval_id);
    return MPL_OK;
}
MPL_EXPORT void micyou_plugin_deinit(void) {
    session_end("deinit");
    if (g_host.clear_interval && g_interval_id) g_host.clear_interval(g_host.ctx, g_interval_id);
    log_info("VoiceKey-Mac 已停止");
    memset(&g_host, 0, sizeof g_host);
}
