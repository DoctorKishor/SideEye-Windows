cbuffer BlurParams : register(b0) {
    float2 texel_size;   // 1 / rt_width, 1 / rt_height
    float2 dir;          // (1,0) for H, (0,1) for V
    float blur_radius;   // in full-res pixels
    float strength;      // 0..1
    float tint_alpha;    // 0.35 * strength (or fallback alpha)
    float sweeping;      // 1.0 if directional sweep, 0.0 if uniform
    float2 mask_start;   // in pixel coords (+y up, matching macOS frontMask)
    float2 mask_end;     // in pixel coords (+y up)
    float2 screen_size;  // full swapchain width, height
    float has_desktop;   // 1.0 if desktop SRV valid, 0.0 for fallback frosted tint
    float _pad;
};

Texture2D src_tex : register(t0);
SamplerState lin_samp : register(s0);

struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut vs_fullscreen(uint vid : SV_VertexID) {
    VSOut o;
    float2 uv = float2((vid << 1) & 2, vid & 2);
    o.uv = uv;
    o.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return o;
}

float4 ps_downsample(VSOut i) : SV_TARGET {
    return float4(src_tex.Sample(lin_samp, i.uv).rgb, 1.0);
}

// 13-tap Gaussian separable blur (sigma ~ 0.35 * radius in half-res space).
static const float WEIGHTS[7] = {
    0.19648255, 0.17571363, 0.12098536, 0.06475880, 0.02699548, 0.00876415, 0.00221592
};

float4 ps_blur(VSOut i) : SV_TARGET {
    // Half-res step scaled smoothly across blur_radius (up to 90 px).
    float step_scale = max(blur_radius * 0.125, 0.0);
    float2 step_uv = dir * texel_size * step_scale;

    float3 sum = src_tex.Sample(lin_samp, i.uv).rgb * WEIGHTS[0];
    [unroll]
    for (int k = 1; k < 7; k++) {
        float2 offset = step_uv * (float)k;
        sum += src_tex.Sample(lin_samp, i.uv + offset).rgb * WEIGHTS[k];
        sum += src_tex.Sample(lin_samp, i.uv - offset).rgb * WEIGHTS[k];
    }
    return float4(sum, 1.0);
}

float smootherstep01(float t) {
    t = saturate(t);
    return t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
}

float4 ps_composite(VSOut i) : SV_TARGET {
    float mask = 1.0;
    if (sweeping > 0.5) {
        // Convert pixel coords to (+x right, +y up) matching ShieldController.frontMask.
        float2 p = float2(i.uv.x * screen_size.x, (1.0 - i.uv.y) * screen_size.y);
        float2 seg = mask_end - mask_start;
        float denom = max(dot(seg, seg), 1e-4);
        float t = dot(p - mask_start, seg) / denom;
        mask = smootherstep01(t);
    }

    if (mask <= 0.0005) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }

    if (has_desktop < 0.5) {
        // Fallback frosted dark scrim if DXGI Desktop Duplication is temporarily unavailable.
        float a = saturate(0.55 * strength * mask);
        float3 col = float3(0.04, 0.04, 0.05) * a;
        return float4(col, a);
    }

    float3 blurred = src_tex.Sample(lin_samp, i.uv).rgb;
    float3 tinted = blurred * (1.0 - tint_alpha);

    // Premultiplied alpha for DirectComposition: readable side stays completely transparent.
    float alpha = (sweeping > 0.5) ? mask : saturate(strength > 0.001 ? 1.0 : 0.0);
    return float4(tinted * alpha, alpha);
}
