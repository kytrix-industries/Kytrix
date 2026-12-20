#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

struct GpuBrandLoader {
    vec4 rect;
    float opacity;
    uint clip_id;
    uint motion_id;
    uint variant;
};

layout(std430, set = 1, binding = 0) readonly buffer Data {
    GpuBrandLoader brand_loaders[];
};

layout(location = 0) out vec2 v_canon_pos;
layout(location = 1) out vec2 v_world_pos;
layout(location = 2) flat out uint v_idx;
layout(location = 3) flat out vec2 v_gray_range;
layout(location = 4) flat out vec2 v_green_range;
layout(location = 5) flat out float v_aa_scale;

vec2 eval_ribbon_window(float p) {
    if (p < 0.34) {
        float t = p / 0.34;
        float inv = 1.0 - t;
        return vec2(0.0, 1.0 - inv * inv * inv);
    } else if (p < 0.58) {
        return vec2(0.0, 1.0);
    } else if (p < 0.94) {
        float t = (p - 0.58) / 0.36;
        float e = 0.0;
        if (t < 0.5) {
            e = 4.0 * t * t * t;
        } else {
            float inv = -2.0 * t + 2.0;
            e = 1.0 - 0.5 * inv * inv * inv;
        }
        return vec2(e, 1.0);
    }
    return vec2(1.0, 1.0);
}

void main() {
    uint vi = uint(gl_VertexIndex);
    uint ii = uint(gl_InstanceIndex) + pc.base_instance;
    GpuBrandLoader loader = brand_loaders[ii];
    MotionSlot m = load_motion(loader.motion_id);
    vec4 rect = (m.params.w > 0.5) ? m.rect_override : loader.rect;
    vec2 local_abs = expanded_quad(rect, 1.0, vi);
    vec2 world = apply_motion(local_abs, loader.motion_id);
    vec2 canon_pos = ((local_abs - rect.xy) / max(rect.zw, vec2(1.0))) * 256.0;
    float u = m.affine_row0.w;
    float p_gray = fract(u + 0.55);
    float p_green = fract(u + 0.37);
    gl_Position = to_ndc(world);
    v_canon_pos = canon_pos;
    v_world_pos = world;
    v_idx = ii;
    v_gray_range = eval_ribbon_window(p_gray);
    v_green_range = eval_ribbon_window(p_green);
    v_aa_scale = 256.0 / max(min(rect.z, rect.w), 1.0);
}
