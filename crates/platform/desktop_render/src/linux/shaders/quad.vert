#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

struct EffectQuad {
    vec4 rect;
    vec4 radii;
    vec4 fill_a;
    vec4 fill_b;
    vec4 border_color;
    vec4 shadow_color;
    float border_width;
    float shadow_blur;
    float shadow_spread;
    float gradient_angle;
    vec2 shadow_offset;
    uint gradient_kind;
    uint clip_id;
    uint motion_id;
    uint flags;
    uint pad0;
    uint pad1;
};

layout(std430, set = 1, binding = 0) readonly buffer Data {
    EffectQuad quads[];
};

layout(location = 0) out vec2 v_local_pos;
layout(location = 1) out vec2 v_world_pos;
layout(location = 2) flat out uint v_idx;

void main() {
    uint vi = uint(gl_VertexIndex);
    uint ii = uint(gl_InstanceIndex) + pc.base_instance;
    EffectQuad q = quads[ii];
    MotionSlot m = load_motion(q.motion_id);
    vec4 rect = (m.params.w > 0.5) ? m.rect_override : q.rect;
    float pad = (q.flags == 0u)
        ? 1.0
        : max(
            2.0,
            max(q.shadow_blur, 0.0) * 2.5
                + abs(q.shadow_spread)
                + max(abs(q.shadow_offset.x), abs(q.shadow_offset.y))
                + 2.0
        );
    vec2 local_abs = expanded_quad(rect, pad, vi);
    vec2 world = apply_motion(local_abs, q.motion_id);
    gl_Position = to_ndc(world);
    v_local_pos = local_abs - (rect.xy + rect.zw * 0.5);
    v_world_pos = world;
    v_idx = ii;
}
