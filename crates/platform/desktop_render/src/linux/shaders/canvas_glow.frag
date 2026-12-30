#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

struct CanvasGlow {
    vec4 bounds;
    vec4 color;
    vec4 geom_a;
    vec4 geom_b;
    vec4 geom_c;
    vec4 falloff;
    uint kind;
    uint clip_id;
    uint motion_id;
    float max_r;
};

layout(std430, set = 1, binding = 0) readonly buffer Data {
    CanvasGlow canvas_glows[];
};

layout(location = 0) in vec2 v_local_pos;
layout(location = 1) in vec2 v_world_pos;
layout(location = 2) flat in uint v_idx;

layout(location = 0) out vec4 frag_color;

float sd_box_2d(vec2 p, vec2 half_sz) {
    vec2 q = abs(p) - half_sz;
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0);
}

vec2 sd_segment_t(vec2 p, vec2 a, vec2 b) {
    vec2 pa = p - a;
    vec2 ba = b - a;
    float denom = dot(ba, ba);
    float t = (denom <= 0.000001) ? 0.0 : clamp(dot(pa, ba) / max(denom, 0.000001), 0.0, 1.0);
    return vec2(length(pa - ba * t), t);
}

float eval_dual_bloom(float d, vec4 falloff, float max_r) {
    if (d >= max_r) {
        return 0.0;
    }
    float s_in = max(falloff.x, 0.5);
    float s_out = max(falloff.y, 0.5);
    float d2 = d * d;
    float g_in = falloff.z * exp(-0.5 * d2 / (s_in * s_in));
    float g_out = falloff.w * exp(-0.5 * d2 / (s_out * s_out));
    float u = clamp(d / max(max_r, 1.0), 0.0, 1.0);
    float win = 1.0 - smoothstep(0.72, 1.0, u);
    return clamp((g_in + g_out) * win, 0.0, 0.85);
}

void main() {
    CanvasGlow g = canvas_glows[v_idx];
    vec2 p = v_local_pos;
    uint kind = g.kind;
    float max_r = g.max_r;
    float intensity = 0.0;

    if (kind == 0u) {
        vec2 body_c = 0.5 * (g.geom_a.xy + g.geom_a.zw);
        vec2 body_h = max(0.5 * (g.geom_a.zw - g.geom_a.xy), vec2(0.5));
        float d_body = sd_box_2d(p - body_c, body_h);
        float d = d_body;
        if (g.geom_b.z > g.geom_b.y && g.geom_b.w > 0.0) {
            vec2 swk = sd_segment_t(p, vec2(g.geom_b.x, g.geom_b.y), vec2(g.geom_b.x, g.geom_b.z));
            float d_wick = swk.x - g.geom_b.w * 0.5;
            d = min(d, d_wick);
        }
        intensity = eval_dual_bloom(max(d, 0.0), g.falloff, max_r);
    } else if (kind == 1u) {
        vec2 body_c = 0.5 * (g.geom_a.xy + g.geom_a.zw);
        vec2 body_h = max(0.5 * (g.geom_a.zw - g.geom_a.xy), vec2(0.5));
        float d_body = sd_box_2d(p - body_c, body_h);
        float sw = max(g.geom_c.x, 1.0);
        if (d_body < -sw) {
            discard;
        }
        float d = max(d_body, 0.0);
        if (g.geom_b.w > 0.0) {
            if (g.geom_a.y > g.geom_b.y) {
                vec2 su = sd_segment_t(p, vec2(g.geom_b.x, g.geom_b.y), vec2(g.geom_b.x, g.geom_a.y));
                float du = su.x - g.geom_b.w * 0.5;
                d = min(d, max(du, 0.0));
            }
            if (g.geom_b.z > g.geom_a.w) {
                vec2 sl = sd_segment_t(p, vec2(g.geom_b.x, g.geom_a.w), vec2(g.geom_b.x, g.geom_b.z));
                float dl = sl.x - g.geom_b.w * 0.5;
                d = min(d, max(dl, 0.0));
            }
        }
        intensity = eval_dual_bloom(d, g.falloff, max_r);
    } else if (kind == 2u) {
        float hw = max(g.geom_a.w, 1.0) * 0.5;
        vec2 st = sd_segment_t(p, vec2(g.geom_a.x, g.geom_a.y), vec2(g.geom_a.x, g.geom_a.z));
        float d = st.x - hw;
        if (g.geom_a.x > g.geom_b.x + 0.25) {
            vec2 so = sd_segment_t(p, vec2(g.geom_b.x, g.geom_b.y), vec2(g.geom_a.x, g.geom_b.y));
            d = min(d, so.x - hw);
        }
        if (g.geom_b.z > g.geom_a.x + 0.25) {
            vec2 sc = sd_segment_t(p, vec2(g.geom_a.x, g.geom_b.w), vec2(g.geom_b.z, g.geom_b.w));
            d = min(d, sc.x - hw);
        }
        intensity = eval_dual_bloom(max(d, 0.0), g.falloff, max_r);
    } else {
        vec2 tip = g.geom_a.xy;
        float d_tip = max(length(p - tip) - g.geom_a.z, 0.0);
        intensity = eval_dual_bloom(d_tip, g.falloff, max_r);
        float hw = max(g.geom_a.w, 1.0) * 0.5;
        bool has_seg1 = g.geom_c.x > 0.5;
        bool has_seg2 = g.geom_c.y > 0.5;
        if (has_seg1) {
            vec2 s1 = sd_segment_t(p, g.geom_b.xy, tip);
            float fade1 = has_seg2
                ? mix(0.28, 0.52, s1.y)
                : (smoothstep(0.0, 1.0, s1.y) * 0.50);
            vec4 f1 = vec4(g.falloff.x * 0.85, g.falloff.y * 0.65, g.falloff.z * fade1, g.falloff.w * fade1);
            intensity = max(intensity, eval_dual_bloom(max(s1.x - hw, 0.0), f1, max_r));
        }
        if (has_seg2) {
            vec2 s2 = sd_segment_t(p, g.geom_b.zw, g.geom_b.xy);
            float fade2 = smoothstep(0.0, 1.0, s2.y) * 0.28;
            vec4 f2 = vec4(g.falloff.x * 0.85, g.falloff.y * 0.65, g.falloff.z * fade2, g.falloff.w * fade2);
            intensity = max(intensity, eval_dual_bloom(max(s2.x - hw, 0.0), f2, max_r));
        }
    }

    if (intensity <= 0.0001) {
        discard;
    }
    float clip_cov = eval_clip(v_world_pos, g.clip_id);
    MotionSlot m = load_motion(g.motion_id);
    float out_a = intensity * g.color.a * clip_cov * m.params.x;
    if (out_a <= 0.0001) {
        discard;
    }
    frag_color = vec4(g.color.rgb * out_a, out_a);
}
