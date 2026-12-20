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

layout(location = 0) in vec2 v_local_pos;
layout(location = 1) in vec2 v_world_pos;
layout(location = 2) flat in uint v_idx;

layout(location = 0) out vec4 frag_color;

float shadow_coverage(vec2 p, vec2 half_sz, vec4 radii, float blur, float spread) {
    float d = sd_rounded_rect(
        p,
        max(half_sz + vec2(spread), vec2(0.5)),
        max(radii + vec4(spread), vec4(0.0))
    );
    if (blur <= 0.5) {
        return clamp(0.5 - d, 0.0, 1.0);
    }
    float x = d / (max(blur * 0.5, 0.5) * 1.41421356);
    float a = abs(x);
    float t = 1.0 / (1.0 + 0.3275911 * a);
    float erf = sign(x)
        * (1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * exp(-a * a));
    return clamp(0.5 * (1.0 - erf), 0.0, 1.0);
}

vec4 over_premul(vec4 src, vec4 dst) {
    return src + dst * (1.0 - src.a);
}

void main() {
    EffectQuad q = quads[v_idx];
    MotionSlot m = load_motion(q.motion_id);
    vec4 rect = (m.params.w > 0.5) ? m.rect_override : q.rect;
    if (rect.z <= 0.5 || rect.w <= 0.5) {
        discard;
    }
    vec2 half_sz = rect.zw * 0.5;
    float clip_cov = eval_clip(v_world_pos, q.clip_id);
    if (clip_cov <= 0.0001) {
        discard;
    }
    float outer_cov = clamp(0.5 - sd_rounded_rect(v_local_pos, half_sz, q.radii), 0.0, 1.0);
    if (q.flags == 0u) {
        vec4 col = (m.params.y > 0.5) ? m.color_override : q.fill_a;
        vec4 res = col * (outer_cov * clip_cov * m.params.x);
        if (res.a <= 0.0001) {
            discard;
        }
        frag_color = res;
        return;
    }
    vec4 accum = vec4(0.0);
    if (q.shadow_color.a > 0.0001) {
        float sc = shadow_coverage(
            v_local_pos - q.shadow_offset,
            half_sz,
            q.radii,
            q.shadow_blur,
            q.shadow_spread
        );
        if (sc > 0.0001) {
            accum = q.shadow_color * sc;
        }
    }
    if (outer_cov > 0.0001) {
        vec4 fill_col = q.fill_a;
        if (q.gradient_kind == 1u || q.gradient_kind == 2u) {
            float t = (q.gradient_kind == 1u)
                ? clamp((v_local_pos.x + half_sz.x) / max(rect.z, 1.0), 0.0, 1.0)
                : clamp((v_local_pos.y + half_sz.y) / max(rect.w, 1.0), 0.0, 1.0);
            vec4 bg = mix(q.fill_a, q.fill_b, t);
            vec3 delta = (bg - (q.fill_a + q.fill_b) * 0.5).rgb;
            vec4 tinted = vec4(
                clamp(m.color_override.rgb + delta, vec3(0.0), m.color_override.aaa),
                m.color_override.a
            );
            fill_col = (m.params.y > 0.5) ? tinted : bg;
        } else if (m.params.y > 0.5) {
            fill_col = m.color_override;
        } else if (q.gradient_kind == 3u) {
            float rt = clamp(
                length((v_local_pos - vec2(0.0, -half_sz.y * 0.35)) / max(half_sz, vec2(1.0))) * 0.85,
                0.0,
                1.0
            );
            fill_col = mix(q.fill_a, q.fill_b, rt * rt * (3.0 - 2.0 * rt));
        }
        if (q.border_width > 0.0 && (q.border_color.a > 0.0001 || m.params.z > 0.5)) {
            float ic = clamp(
                0.5 - sd_rounded_rect(
                    v_local_pos,
                    max(half_sz - vec2(q.border_width), vec2(0.0)),
                    max(q.radii - vec4(q.border_width), vec4(0.0))
                ),
                0.0,
                1.0
            );
            float bc = max(outer_cov - ic, 0.0);
            vec4 bcol = (m.params.z > 0.5) ? m.border_override : q.border_color;
            vec4 surf = fill_col * ic + over_premul(bcol, fill_col) * bc;
            if (surf.a > 0.0001) {
                accum = over_premul(surf, accum);
            }
        } else if (fill_col.a > 0.0001) {
            accum = over_premul(fill_col * outer_cov, accum);
        }
    }
    vec4 final_col = accum * (clip_cov * m.params.x);
    if (final_col.a <= 0.0001) {
        discard;
    }
    frag_color = final_col;
}
