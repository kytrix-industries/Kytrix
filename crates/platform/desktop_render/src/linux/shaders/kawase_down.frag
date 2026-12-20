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

layout(location = 0) in vec2 v_uv;

layout(location = 0) out vec4 frag_color;

vec4 sample_clamped(vec2 uv) {
    return textureLod(src_tex, clamp(uv, bd.uv_min, bd.uv_max), 0.0);
}

void main() {
    vec2 base_uv = v_uv * bd.uv_scale;
    vec2 o = bd.texel_offset;
    frag_color = (sample_clamped(base_uv) * 4.0
        + sample_clamped(base_uv + vec2(-o.x, -o.y))
        + sample_clamped(base_uv + vec2(o.x, -o.y))
        + sample_clamped(base_uv + vec2(-o.x, o.y))
        + sample_clamped(base_uv + vec2(o.x, o.y))) * 0.125;
}
