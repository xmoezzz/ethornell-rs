#include <metal_stdlib>
using namespace metal;

struct QuadVertex {
    float2 position;
    float2 texcoord;
    float opacity;
    float ignore_source_alpha;
};

struct QuadVertexOut {
    float4 position [[position]];
    float2 texcoord;
    float opacity;
    float ignore_source_alpha;
};

vertex QuadVertexOut quad_vs(
    const device QuadVertex* vertices [[buffer(0)]],
    uint vid [[vertex_id]]
) {
    QuadVertex v = vertices[vid];
    QuadVertexOut out;
    out.position = float4(v.position, 0.0f, 1.0f);
    out.texcoord = v.texcoord;
    out.opacity = v.opacity;
    out.ignore_source_alpha = v.ignore_source_alpha;
    return out;
}

fragment float4 quad_fs(
    QuadVertexOut in [[stage_in]],
    texture2d<float> tex [[texture(0)]],
    sampler samp [[sampler(0)]]
) {
    float4 c = tex.sample(samp, in.texcoord);
    float source_alpha = in.ignore_source_alpha > 0.5f ? 1.0f : c.a;
    return float4(c.rgb, source_alpha * in.opacity);
}

vertex float4 fullscreen_vs(uint vid [[vertex_id]]) {
    const float2 corners[3] = {
        float2(-1.0f, -1.0f),
        float2( 3.0f, -1.0f),
        float2(-1.0f,  3.0f)
    };
    return float4(corners[vid], 0.0f, 1.0f);
}

struct FilterUniform {
    float4 viewport;
    int4 color;
    int4 settings;
};

static inline int4 sprite_crossfade(int4 p, int4 s, int level, int kind) {
    int inverse = 256 - level;
    if (kind == 1) {
        return p + (((s - p) * level) >> 8);
    }
    if (kind != 2) {
        return (p * inverse + s * level + int4(128)) >> 8;
    }
    if (p.a == s.a) {
        if (p.a == 0) {
            return int4(0);
        }
        int3 rgb = s.rgb + (((p.rgb - s.rgb) * (inverse >> 1)) >> 7);
        return int4(rgb, p.a);
    }
    int primary = inverse * p.a;
    int total = primary + level * s.a;
    if (total == 0) {
        return int4(0);
    }
    int weight = (primary << 7) / total;
    int3 rgb = s.rgb + (((p.rgb - s.rgb) * weight) >> 7);
    return int4(rgb, total >> 8);
}

fragment float4 screen_filter_fs(
    float4 position [[position]],
    texture2d<float> source [[texture(0)]],
    texture2d<float> mask [[texture(1)]],
    constant FilterUniform& parameters [[buffer(0)]]
) {
    uint2 pixel = uint2(position.xy);
    float4 base = source.read(pixel);
    int mode = parameters.settings.x;
    if (mode == -2) {
        float4 secondary = mask.read(pixel);
        int4 p = int4(round(base * 255.0f));
        int4 s = int4(round(secondary * 255.0f));
        return float4(sprite_crossfade(p, s, parameters.settings.y, parameters.color.b)) / 255.0f;
    }
    if (mode < 0) {
        return base;
    }
    float2 uv = (position.xy - parameters.viewport.xy) / parameters.viewport.zw;
    if (any(uv < float2(0.0f)) || any(uv >= float2(1.0f))) {
        return base;
    }
    int3 color = parameters.color.rgb;
    int3 old = int3(round(base.rgb * 255.0f));
    int level = parameters.settings.y;
    int half_level = level >> 1;
    int3 rgb = old;
    if (parameters.settings.w != 0) {
        int2 mask_dims = int2(int(mask.get_width()), int(mask.get_height()));
        int2 mask_pos = clamp(int2(uv * float2(mask_dims)), int2(0), max(mask_dims - int2(1), int2(0)));
        int value = int(round(mask.read(uint2(mask_pos)).r * 255.0f));
        uint shift = uint(parameters.settings.z) & 31u;
        int keep = clamp(256 - level * ((1 << shift) + 1) + (value << shift), 0, 256);
        rgb = color + (((old - color) * (keep >> 1)) >> 7);
    } else {
        switch (mode) {
            case 0:
                rgb = (old * (256 - level) + color * level) >> 8;
                break;
            case 1:
                if (all(color == int3(0))) {
                    rgb = old - int3((255 * level) >> 8);
                } else {
                    rgb = old + ((color * level) >> 8);
                }
                break;
            case 2: {
                int luma = 77 * old.r + 150 * old.g + 29 * old.b;
                int3 tint = (color * luma) >> 16;
                rgb = old + (((tint - old) * half_level) >> 7);
                break;
            }
            case 3:
                rgb = old + ((((old ^ color) - old) * half_level) >> 7);
                break;
            default:
                break;
        }
    }
    return float4(float3(clamp(rgb, int3(0), int3(255))) / 255.0f, base.a);
}

fragment float4 movie_yuv_fs(
    float4 position [[position]],
    texture2d<uint> luma [[texture(0)]],
    texture2d<uint> cb [[texture(1)]],
    texture2d<uint> cr [[texture(2)]]
) {
    uint2 pixel = uint2(position.xy);
    int c = max(int(luma.read(pixel).r) - 16, 0);
    int d = int(cb.read(pixel / 2u).r) - 128;
    int e = int(cr.read(pixel / 2u).r) - 128;
    // Match the portable BT.601 limited-range converter byte for byte.
    int3 rgb = int3(
        298 * c + 409 * e,
        298 * c - 100 * d - 208 * e,
        298 * c + 516 * d
    );
    float3 rgba = float3(clamp((rgb + int3(128)) >> 8, int3(0), int3(255)));
    return float4(rgba / 255.0f, 1.0f);
}
