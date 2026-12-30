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

layout(location = 0) out vec2 v_local_pos;
layout(location = 1) out vec2 v_world_pos;
layout(location = 2) flat out uint v_idx;

void main() {
    uint vi = uint(gl_VertexIndex);
    uint ii = uint(gl_InstanceIndex) + pc.base_instance;
    CanvasGlow g = canvas_glows[ii];
    vec2 local_abs = mix(g.bounds.xy, g.bounds.zw, quad_uv(vi));
    vec2 world = apply_motion(local_abs, g.motion_id);
    gl_Position = to_ndc(world);
    v_local_pos = local_abs;
    v_world_pos = world;
    v_idx = ii;
}
