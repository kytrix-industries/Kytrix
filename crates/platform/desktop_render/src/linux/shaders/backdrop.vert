#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

layout(location = 0) out vec2 v_uv;

void main() {
    uint vi = uint(gl_VertexIndex);
    vec2 p;
    vec2 u;
    if (vi == 0u) {
        p = vec2(-1.0, -1.0);
        u = vec2(0.0, 0.0);
    } else if (vi == 1u) {
        p = vec2(3.0, -1.0);
        u = vec2(2.0, 0.0);
    } else {
        p = vec2(-1.0, 3.0);
        u = vec2(0.0, 2.0);
    }
    gl_Position = vec4(p, 0.0, 1.0);
    v_uv = u;
}
