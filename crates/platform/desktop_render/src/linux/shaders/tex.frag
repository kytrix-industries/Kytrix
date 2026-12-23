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

layout(set = 2, binding = 0) uniform sampler2D src_tex;

layout(location = 0) in vec2 v_uv;
layout(location = 1) in vec2 v_local_pos;
layout(location = 2) in vec2 v_world_pos;
layout(location = 3) flat in uint v_idx;
layout(location = 4) flat in float v_mask_bias;

layout(location = 0) out vec4 frag_color;

void main() {
    TexQuad q = tex_quads[v_idx];
    MotionSlot m = load_motion(q.info.y);
    vec2 tex_dims = max(vec2(textureSize(src_tex, 0)), vec2(1.0));
    vec2 half_tex = 0.5 / tex_dims;
    vec2 uv_mid = (q.uv.xy + q.uv.zw) * 0.5;
    vec2 uv_lo = min(q.uv.xy + half_tex, uv_mid);
    vec2 uv_hi = max(q.uv.zw - half_tex, uv_mid);
    vec2 uv = (q.info.z != 0u) ? clamp(v_uv, uv_lo, uv_hi) : v_uv;
    vec4 s = textureLod(src_tex, uv, 0.0);
    float cov = eval_clip(v_world_pos, q.info.x);
    if (q.info.z == 2u) {
        cov *= clamp(0.5 - sd_rounded_rect(v_local_pos, q.rect.zw * 0.5, q.radii), 0.0, 1.0);
    }
    float op = m.params.x;
    vec4 col = (q.info.z != 1u && m.params.y > 0.5) ? m.color_override : q.color;
    if (q.info.z == 0u) {
        float raw = s.r;
        if (raw <= 0.0001) {
            discard;
        }
        float adj = raw + v_mask_bias * raw * (1.0 - raw);
        float mask = adj * cov;
        if (mask <= 0.0001) {
            discard;
        }
        frag_color = col * (op * mask);
        return;
    }
    float a = clamp(s.a, 0.0, 1.0);
    if (a <= 0.0001 || cov <= 0.0001) {
        discard;
    }
    vec4 mul = (q.info.z == 1u)
        ? vec4(col.a * op * cov)
        : (col * (op * cov));
    frag_color = vec4(s.rgb, a) * mul;
}
