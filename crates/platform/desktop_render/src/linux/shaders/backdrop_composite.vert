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

layout(location = 0) out vec2 v_local_pos;
layout(location = 1) out vec2 v_world_pos;
layout(location = 2) out vec2 v_screen_uv;

void main() {
    uint vi = uint(gl_VertexIndex);
    vec2 local_abs = expanded_quad(bd.rect, 1.0, vi);
    vec2 world = apply_motion(local_abs, bd.motion_id);
    gl_Position = to_ndc(world);
    v_local_pos = local_abs - (bd.rect.xy + bd.rect.zw * 0.5);
    v_world_pos = world;
    v_screen_uv = clamp(world * pc.inv_viewport, 0.0, 1.0);
}
