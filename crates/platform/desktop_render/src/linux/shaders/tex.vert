#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

struct TexQuad {
    vec4 rect;
    vec4 uv;
    vec4 color;
    vec4 radii;
    uvec4 info;
};

layout(std430, set = 1, binding = 0) readonly buffer Data {
    TexQuad tex_quads[];
};

layout(location = 0) out vec2 v_uv;
layout(location = 1) out vec2 v_local_pos;
layout(location = 2) out vec2 v_world_pos;
layout(location = 3) flat out uint v_idx;
layout(location = 4) flat out float v_mask_bias;

void main() {
    uint vi = uint(gl_VertexIndex);
    uint ii = uint(gl_InstanceIndex) + pc.base_instance;
    TexQuad q = tex_quads[ii];
    float pad = (q.info.z == 2u) ? 1.0 : 0.0;
    vec2 local_abs = expanded_quad(q.rect, pad, vi);
    vec2 half_sz = q.rect.zw * 0.5;
    vec2 lp = local_abs - (q.rect.xy + half_sz);
    vec2 c = (lp + half_sz) / max(q.rect.zw, vec2(1.0));
    MotionSlot m = load_motion(q.info.y);
    bool is_pure_translate = abs(m.affine_row0.x - 1.0) <= 0.0001
        && abs(m.affine_row0.y) <= 0.0001
        && abs(m.affine_row1.x) <= 0.0001
        && abs(m.affine_row1.y - 1.0) <= 0.0001;
    vec2 snapped_world = local_abs + floor(vec2(m.affine_row0.z, m.affine_row1.z) + vec2(0.5));
    vec2 world = (q.info.z != 2u && is_pure_translate)
        ? snapped_world
        : apply_motion(local_abs, q.info.y);
    vec4 col = (q.info.z != 1u && m.params.y > 0.5) ? m.color_override : q.color;
    vec3 fg_lin = col.rgb / max(col.a, 1e-5);
    float fg_t = sqrt(clamp(dot(fg_lin, vec3(0.2126, 0.7152, 0.0722)), 0.0, 1.0));
    gl_Position = to_ndc(world);
    v_uv = mix(q.uv.xy, q.uv.zw, c);
    v_local_pos = lp;
    v_world_pos = world;
    v_idx = ii;
    v_mask_bias = mix(0.80, -0.60, fg_t);
}
