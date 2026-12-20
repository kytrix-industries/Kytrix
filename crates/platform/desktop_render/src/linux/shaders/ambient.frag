#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

layout(std140, set = 1, binding = 0) uniform AmbientUbo {
    vec4 base_color;
    vec4 spot_color;
    vec4 top_tint;
    vec4 bottom_bounce;
    vec4 spot_geom;
    vec4 spot_curve;
    vec4 frost_params;
    vec4 rim_params;
} amb;

layout(location = 0) out vec4 frag_color;

float eval_spotlight(vec2 uv, float spread_scale) {
    vec2 d = uv - amb.spot_geom.xy;
    float hemi = (d.y < 0.0) ? smoothstep(-0.03, 0.0, d.y) : 1.0;
    float dy = max(d.y, 0.0);
    vec2 inv_s = amb.spot_geom.zw / max(spread_scale, 0.1);
    vec2 e = vec2(d.x * 2.0 * inv_s.x, dy * inv_s.y);
    float r = length(e);
    float dome_t = 1.0 - smoothstep(0.0, 1.0, r);
    float dome = ((dome_t > 0.0001) ? pow(max(dome_t, 0.0001), amb.spot_curve.z) : 0.0) * amb.spot_curve.y;
    vec2 ce = vec2(d.x * 2.4 * inv_s.x, dy * 1.9 * inv_s.y);
    float core = exp(-dot(ce, ce) * 4.5) * amb.spot_curve.x;
    return hemi * (core + dome);
}

float ign_noise(vec2 p) {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715)))) - 0.5;
}

void main() {
    vec2 uv = gl_FragCoord.xy * pc.inv_viewport;
    float py = gl_FragCoord.y;
    float top_h = amb.frost_params.x;
    float bot_h = amb.frost_params.y;
    float w_top = 0.0;
    if (top_h > 0.5 && py < top_h) {
        float t = clamp(1.0 - py / top_h, 0.0, 1.0);
        w_top = t * t * (3.0 - 2.0 * t);
    }
    float dist_bot = pc.viewport.y - py;
    float w_bot = 0.0;
    if (bot_h > 0.5 && dist_bot < bot_h) {
        float t = clamp(1.0 - dist_bot / bot_h, 0.0, 1.0);
        w_bot = t * t * (3.0 - 2.0 * t);
    }
    float light = eval_spotlight(uv, 1.0);
    if (w_top > 0.0001 && amb.frost_params.z > 0.0001) {
        float diffused = eval_spotlight(uv, 1.0 + amb.frost_params.z * w_top);
        light = mix(light, diffused, w_top * 0.72);
    }
    vec3 col = amb.base_color.rgb + amb.spot_color.rgb * light;
    float noise = ign_noise(floor(gl_FragCoord.xy));
    float x_dist = (uv.x - 0.5) * 2.0;
    float arch_base = max(0.0, 1.0 - x_dist * x_dist);
    float arch = (arch_base > 0.0001) ? pow(max(arch_base, 0.0001), 0.85) : 0.0;
    float rim_w = max(amb.rim_params.z, 0.5);
    if (w_top > 0.0001) {
        float frost_a = amb.top_tint.a * w_top;
        col = col * (1.0 - frost_a) + amb.top_tint.rgb * w_top;
        float rim_t = exp(-py / rim_w) * (0.28 + 0.72 * arch);
        col += (vec3(0.45) + amb.spot_color.rgb * 0.55) * amb.rim_params.x * rim_t;
        col += vec3(noise * amb.frost_params.w * w_top);
    }
    if (w_bot > 0.0001) {
        float arch_mod = (1.0 - amb.bottom_bounce.a) + amb.bottom_bounce.a * arch;
        col += amb.bottom_bounce.rgb * (w_bot * arch_mod);
        float rim_b = exp(-dist_bot / rim_w) * (0.35 + 0.65 * arch);
        col += (vec3(0.55) + amb.spot_color.rgb * 0.45) * amb.rim_params.y * rim_b;
        col += vec3(noise * amb.frost_params.w * w_bot * 0.85);
    }
    vec3 dither_scale = max(
        2.2 * pow(max(col, vec3(0.001)), vec3(0.58)),
        vec3(0.0004)
    );
    col += dither_scale * (noise * (0.75 / 255.0));
    frag_color = vec4(clamp(col, vec3(0.0), vec3(1.0)), 1.0);
}
