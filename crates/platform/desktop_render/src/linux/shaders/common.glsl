struct ClipEntry {
    vec4 rect;
    vec4 radii;
    int parent;
    uint motion_id;
    uint pad1;
    uint pad2;
};

struct MotionSlot {
    vec4 affine_row0;
    vec4 affine_row1;
    vec4 color_override;
    vec4 border_override;
    vec4 rect_override;
    vec4 params;
};

layout(push_constant) uniform PushConstants {
    vec2 viewport;
    vec2 inv_viewport;
    uint base_instance;
    uint extra_idx;
    uint pad0;
    uint pad1;
} pc;

layout(std430, set = 0, binding = 0) readonly buffer Clips {
    ClipEntry clips[];
};

layout(std430, set = 0, binding = 1) readonly buffer Motions {
    MotionSlot motions[];
};

float corner_radius_for(vec2 p, vec4 radii) {
    if (p.x >= 0.0) {
        return (p.y >= 0.0) ? radii.z : radii.y;
    }
    return (p.y >= 0.0) ? radii.w : radii.x;
}

float sd_rounded_rect(vec2 p, vec2 half_sz, vec4 radii) {
    float r = clamp(corner_radius_for(p, radii), 0.0, max(min(half_sz.x, half_sz.y), 0.0));
    vec2 q = abs(p) - half_sz + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2(0.0))) - r;
}

MotionSlot load_motion(uint mid) {
    return motions[mid];
}

vec2 apply_motion(vec2 p, uint mid) {
    if (mid == 0u) {
        return p;
    }
    MotionSlot m = motions[mid];
    return vec2(
        m.affine_row0.x * p.x + m.affine_row0.y * p.y + m.affine_row0.z,
        m.affine_row1.x * p.x + m.affine_row1.y * p.y + m.affine_row1.z
    );
}

float eval_clip(vec2 world_pos, uint start_clip) {
    if (start_clip == 0u) {
        return 1.0;
    }
    float cov = 1.0;
    int cid = int(start_clip);
    uint guard = 0u;
    while (cid > 0 && guard < 64u) {
        ClipEntry c = clips[uint(cid)];
        if (c.rect.z <= 0.0 || c.rect.w <= 0.0) {
            return 0.0;
        }
        vec2 half_sz = c.rect.zw * 0.5;
        vec2 p = world_pos;
        if (c.motion_id != 0u) {
            MotionSlot cm = motions[c.motion_id];
            float det = cm.affine_row0.x * cm.affine_row1.y - cm.affine_row0.y * cm.affine_row1.x;
            if (abs(det) <= 0.00001) {
                return 0.0;
            }
            vec2 d = world_pos - vec2(cm.affine_row0.z, cm.affine_row1.z);
            p = vec2(
                cm.affine_row1.y * d.x - cm.affine_row0.y * d.y,
                -cm.affine_row1.x * d.x + cm.affine_row0.x * d.y
            ) / det;
        }
        cov *= clamp(0.5 - sd_rounded_rect(p - (c.rect.xy + half_sz), half_sz, c.radii), 0.0, 1.0);
        if (cov <= 0.0001) {
            return 0.0;
        }
        cid = c.parent;
        guard += 1u;
    }
    return cov;
}

vec4 to_ndc(vec2 p) {
    return vec4(
        p.x * pc.inv_viewport.x * 2.0 - 1.0,
        p.y * pc.inv_viewport.y * 2.0 - 1.0,
        0.0,
        1.0
    );
}

vec2 quad_uv(uint vi) {
    switch (vi) {
        case 0u:
        case 3u:
            return vec2(0.0, 0.0);
        case 1u:
            return vec2(1.0, 0.0);
        case 2u:
        case 4u:
            return vec2(1.0, 1.0);
        default:
            return vec2(0.0, 1.0);
    }
}

vec2 expanded_quad(vec4 rect, float pad, uint vi) {
    return rect.xy - vec2(pad) + quad_uv(vi) * (rect.zw + vec2(pad * 2.0));
}
