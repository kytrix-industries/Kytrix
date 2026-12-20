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

void main() {
    vec2 uv = clamp(v_uv * bd.uv_scale, bd.uv_min, bd.uv_max);
    frag_color = textureLod(src_tex, uv, 0.0) * clamp(bd.texel_offset.x, 0.0, 1.0);
}
