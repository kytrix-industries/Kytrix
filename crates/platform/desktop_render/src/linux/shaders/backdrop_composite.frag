#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

layout(std140, set = 1, binding = 0) uniform BackdropUbo {
    vec4 rect;
    vec4 radii;
    vec2 texel_offset;
    vec2 uv_scale;
    vec2 uv_min;
    vec2 uv_max;
    uint clip_id;
    uint motion_id;
    uint pad0;
    uint pad1;
} bd;

layout(set = 1, binding = 1) uniform sampler2D src_tex;

layout(location = 0) in vec2 v_local_pos;
layout(location = 1) in vec2 v_world_pos;
layout(location = 2) in vec2 v_screen_uv;

layout(location = 0, index = 0) out vec4 frag_color;
layout(location = 0, index = 1) out vec4 frag_mask;

float linear_to_srgb_ch(float c) {
    float x = clamp(c, 0.0, 1.0);
    if (x <= 0.0031308) {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

vec3 linear_to_srgb(vec3 c) {
    return vec3(
        linear_to_srgb_ch(c.x),
        linear_to_srgb_ch(c.y),
        linear_to_srgb_ch(c.z)
    );
}

float srgb_to_linear_ch(float c) {
    float x = clamp(c, 0.0, 1.0);
    if (x <= 0.04045) {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}

vec3 srgb_to_linear(vec3 c) {
    return vec3(
        srgb_to_linear_ch(c.x),
        srgb_to_linear_ch(c.y),
        srgb_to_linear_ch(c.z)
    );
}

void main() {
    float cov = clamp(0.5 - sd_rounded_rect(v_local_pos, bd.rect.zw * 0.5, bd.radii), 0.0, 1.0);
    if (cov <= 0.0001) {
        discard;
    }
    MotionSlot m = load_motion(bd.motion_id);
    float mask = cov * eval_clip(v_world_pos, bd.clip_id) * clamp(m.params.x, 0.0, 1.0);
    if (mask <= 0.0001) {
        discard;
    }
    vec2 uv = clamp(v_screen_uv * bd.uv_scale, bd.uv_min, bd.uv_max);
    vec4 s = textureLod(src_tex, uv, 0.0);
    float n = fract(sin(dot(floor(v_world_pos), vec2(12.9898, 78.233))) * 43758.5453) - 0.5;
    float dither = n * (0.6 / 255.0);
    float sa = clamp(s.a, 0.0, 1.0);
    vec3 srgb = clamp(linear_to_srgb(s.rgb) + vec3(dither) * sa, vec3(0.0), vec3(1.0));
    vec3 rgb = min(srgb_to_linear(srgb), vec3(sa));
    frag_color = vec4(rgb, sa) * mask;
    frag_mask = vec4(0.0, 0.0, 0.0, mask);
}
