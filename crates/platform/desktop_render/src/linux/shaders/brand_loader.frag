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

layout(location = 0) in vec2 v_canon_pos;
layout(location = 1) in vec2 v_world_pos;
layout(location = 2) flat in uint v_idx;
layout(location = 3) flat in vec2 v_gray_range;
layout(location = 4) flat in vec2 v_green_range;
layout(location = 5) flat in float v_aa_scale;

layout(location = 0) out vec4 frag_color;

float eval_ribbon_sd(vec2 p, uint variant, vec2 range) {
    if (range.y - range.x <= 0.0001) {
        return 1e6;
    }
    bool small = variant != 0u;
    float x_mid = small ? 67.05 : 70.5;
    float hw = small ? 27.2 : 25.0;
    float y_top = small ? 19.88 : 26.0;
    float y0 = small ? 77.6720 : 79.7440;
    float r_top = small ? 17.41 : 16.0;
    float r_end = small ? 18.5 : 17.0;
    float a1 = small ? 0.865258 : 0.890118;
    float r1 = small ? 97.4680 : 94.3840;
    vec2 c1 = small ? vec2(164.5180, 77.6720) : vec2(164.8840, 79.7440);
    vec2 j1 = small ? vec2(101.3155, 151.8707) : vec2(105.4862, 153.0941);
    vec2 t1 = small ? vec2(0.76126956, 0.64843554) : vec2(0.77714596, 0.62932039);
    float r2 = small ? 413.7454 : 450.2218;
    vec2 c2 = small ? vec2(369.6061, -163.0982) : vec2(388.8200, -196.7939);
    vec2 j2 = small ? vec2(162.7334, 195.2159) : vec2(163.7091, 193.1096);
    vec2 t2 = vec2(0.86602540, 0.5);
    vec2 n2 = vec2(-0.5, 0.86602540);
    float s0 = small ? 57.7920 : 53.7440;
    float s1 = small ? 142.1270 : 137.7569;
    float s2 = small ? 217.4036 : 208.4776;
    float s_total = small ? 271.0719 : 255.2584;

    float s = 0.0;
    float d_lat = 0.0;
    if (p.y <= y0) {
        s = p.y - y_top;
        d_lat = abs(p.x - x_mid);
    } else if (dot(p - j1, t1) < 0.0) {
        vec2 v = p - c1;
        float th = 0.0;
        if (dot(v, v) >= 1e-6) {
            th = clamp(atan(v.y, -v.x), 0.0, a1);
        }
        s = s0 + r1 * th;
        d_lat = abs(length(v) - r1);
    } else if (dot(p - j2, t2) < 0.0) {
        vec2 v = p - c2;
        float th = a1;
        if (dot(v, v) >= 1e-6) {
            th = clamp(atan(v.y, -v.x), a1, 1.04719755);
        }
        s = s1 + r2 * (th - a1);
        d_lat = abs(length(v) - r2);
    } else {
        vec2 q = p - j2;
        s = s2 + dot(q, t2);
        d_lat = abs(dot(q, n2));
    }

    float s_a = range.x * s_total;
    float s_b = range.y * s_total;
    float half_len = 0.5 * (s_b - s_a);
    float ds = s - 0.5 * (s_a + s_b);
    float r_cap = (ds < 0.0) ? r_top : r_end;
    float r = min(r_cap, min(half_len, hw));
    vec2 box_q = vec2(abs(ds) - half_len + r, d_lat - hw + r);
    return min(max(box_q.x, box_q.y), 0.0) + length(max(box_q, vec2(0.0))) - r;
}

vec3 eval_desc_gradient(vec2 p) {
    vec2 a = vec2(56.0, 28.0);
    vec2 ab = vec2(150.0, 196.0);
    float t = clamp(dot(p - a, ab) / 60916.0, 0.0, 1.0);
    vec3 c0 = vec3(0.06847817, 0.08021982, 0.11193243);
    vec3 c1 = vec3(0.13286832, 0.15592646, 0.21586050);
    vec3 c2 = vec3(0.24228112, 0.27889426, 0.36625260);
    if (t <= 0.55) {
        return mix(c0, c1, t / 0.55);
    }
    return mix(c1, c2, (t - 0.55) / 0.45);
}

vec3 eval_asc_gradient(vec2 p) {
    vec2 a = vec2(56.0, 228.0);
    vec2 ab = vec2(150.0, -198.0);
    float t = clamp(dot(p - a, ab) / 61704.0, 0.0, 1.0);
    vec3 c0 = vec3(0.00802319, 0.27049779, 0.13843162);
    vec3 c1 = vec3(0.02732089, 0.52711513, 0.25818285);
    vec3 c2 = vec3(0.13843162, 0.76052450, 0.45641102);
    if (t <= 0.52) {
        return mix(c0, c1, t / 0.52);
    }
    return mix(c1, c2, (t - 0.52) / 0.48);
}

void main() {
    GpuBrandLoader loader = brand_loaders[v_idx];
    MotionSlot m = load_motion(loader.motion_id);
    vec4 rect = (m.params.w > 0.5) ? m.rect_override : loader.rect;
    if (rect.z <= 0.5 || rect.w <= 0.5) {
        discard;
    }
    float clip_cov = eval_clip(v_world_pos, loader.clip_id);
    if (clip_cov <= 0.0001) {
        discard;
    }
    float alpha_mul = clamp(loader.opacity, 0.0, 1.0) * m.params.x * clip_cov;
    if (alpha_mul <= 0.0001) {
        discard;
    }

    vec2 p = v_canon_pos;
    bool has_green = v_green_range.y - v_green_range.x > 0.0001;
    float d_green_live = 1e6;
    float green_cov = 0.0;
    if (has_green) {
        d_green_live = eval_ribbon_sd(vec2(p.x, 256.0 - p.y), loader.variant, v_green_range);
        green_cov = clamp(0.5 - d_green_live / v_aa_scale, 0.0, 1.0);
        if (green_cov >= 0.999) {
            float out_a = green_cov * alpha_mul;
            frag_color = vec4(eval_asc_gradient(p) * out_a, out_a);
            return;
        }
    }

    bool has_gray = v_gray_range.y - v_gray_range.x > 0.0001;
    float gray_cov = 0.0;
    if (has_gray) {
        float d_gray = eval_ribbon_sd(p, loader.variant, v_gray_range);
        gray_cov = clamp(0.5 - d_gray / v_aa_scale, 0.0, 1.0);
    }

    if (green_cov <= 0.0001 && gray_cov <= 0.0001) {
        discard;
    }

    vec4 accum = vec4(0.0);
    if (gray_cov > 0.0001) {
        vec3 gray_rgb = eval_desc_gradient(p);
        if (has_green) {
            vec3 shadow_rgb = vec3(0.00273174, 0.00604883, 0.00518152);
            float u_rad = clamp(length(p - vec2(98.0, 138.0)) / 56.0, 0.0, 1.0);
            float shadow_a = (u_rad <= 0.58)
                ? mix(0.54, 0.14, u_rad / 0.58)
                : mix(0.14, 0.0, (u_rad - 0.58) / 0.42);
            float prox = 1.0 - smoothstep(0.0, 42.0, d_green_live);
            gray_rgb = mix(gray_rgb, shadow_rgb, shadow_a * prox);
        }
        accum = vec4(gray_rgb * gray_cov, gray_cov);
    }
    if (green_cov > 0.0001) {
        vec4 green_premul = vec4(eval_asc_gradient(p) * green_cov, green_cov);
        accum = green_premul + accum * (1.0 - green_cov);
    }

    vec4 final_col = accum * alpha_mul;
    if (final_col.a <= 0.0001) {
        discard;
    }
    frag_color = final_col;
}
