#version 450
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

void main() {
    uint vi = uint(gl_VertexIndex);
    vec2 p;
    if (vi == 0u) {
        p = vec2(-1.0, -1.0);
    } else if (vi == 1u) {
        p = vec2(3.0, -1.0);
    } else {
        p = vec2(-1.0, 3.0);
    }
    gl_Position = vec4(p, 0.0, 1.0);
}
