#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

struct CanvasDrawUniform {
    uint clip_id;
    uint motion_id;
    uint pad0;
    uint pad1;
};

layout(std430, set = 1, binding = 0) readonly buffer Data {
    CanvasDrawUniform canvas_metas[];
};

layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec4 a_color;
layout(location = 2) in float a_aa_coord;
layout(location = 3) in float a_aa_feather;
layout(location = 4) in uint a_meta_idx;

layout(location = 0) out vec4 v_color;
layout(location = 1) out vec2 v_world_pos;
layout(location = 2) out float v_aa_coord;
layout(location = 3) out float v_aa_feather;
layout(location = 4) flat out uint v_clip_id;

void main() {
    uint ii = uint(gl_InstanceIndex) + pc.base_instance + a_meta_idx;
    CanvasDrawUniform cm = canvas_metas[ii];
    vec2 world = apply_motion(a_pos, cm.motion_id);
    MotionSlot m = load_motion(cm.motion_id);
    gl_Position = to_ndc(world);
    v_color = a_color * m.params.x;
    v_world_pos = world;
    v_aa_coord = a_aa_coord;
    v_aa_feather = a_aa_feather;
    v_clip_id = cm.clip_id;
}
