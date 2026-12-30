#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

layout(location = 0) in vec4 v_color;
layout(location = 1) in vec2 v_world_pos;
layout(location = 2) in float v_aa_coord;
layout(location = 3) in float v_aa_feather;
layout(location = 4) flat in uint v_clip_id;

layout(location = 0) out vec4 frag_color;

void main() {
    float d = abs(v_aa_coord);
    float edge = 0.0;
    if (v_aa_feather < 0.0) {
        edge = exp(v_aa_feather * d * d) * (1.0 - smoothstep(0.85, 1.0, d));
    } else if (v_aa_feather > 0.0) {
        edge = 1.0 - smoothstep(min(max(0.0, 1.0 - v_aa_feather), 0.9999), 1.0, d);
    } else if (d <= 1.0) {
        edge = 1.0;
    }
    if (edge <= 0.0001) {
        discard;
    }
    float cov = edge * eval_clip(v_world_pos, v_clip_id);
    if (cov <= 0.0001) {
        discard;
    }
    frag_color = v_color * cov;
}
