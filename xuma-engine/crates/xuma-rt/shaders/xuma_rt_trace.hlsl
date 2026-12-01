// XUMA ENGINE — Unified Hardware Ray Tracing Shader (DXR 1.1 & Vulkan VK_KHR_ray_query)
// Compiles from one single source to:
//   - DirectX 12 DXIL   : dxc -T cs_6_5 -E CSMain -Fo xuma_rt_d3d12.dxil xuma_rt_trace.hlsl
//   - Vulkan SPIR-V 1.4 : dxc -spirv -fspv-target-env=vulkan1.2 -T cs_6_5 -E CSMain -Fo xuma_rt_vulkan.spv xuma_rt_trace.hlsl

struct RtParams {
    float4 cam_pos;      // xyz = origin, w = tan(fov_y / 2)
    float4 cam_fwd;      // xyz = forward, w = aspect
    float4 cam_right;    // xyz = right, w = shadow_softness
    float4 cam_up;       // xyz = up, w = frame_seed
    float4 light_dir;    // xyz = normalized sun dir, w = spp (float)
    uint4  dims;         // x = width, y = height, z = spp, w = tri_count
};

struct GpuRtTri {
    float4 v0;           // xyz = pos0, w = u0
    float4 v1;           // xyz = pos1, w = u1
    float4 v2;           // xyz = pos2, w = u2
    float4 n0;           // xyz = norm0, w = v0
    float4 n1;           // xyz = norm1, w = v1
    float4 n2;           // xyz = norm2, w = v2
    float4 base_color;   // rgba
    float4 pbr_params;   // x = metallic, y = roughness, z = reflectivity, w = checker_scale
};

[[vk::binding(0, 0)]] ConstantBuffer<RtParams> cb : register(b0);
[[vk::binding(1, 0)]] RaytracingAccelerationStructure scene_tlas : register(t0);
[[vk::binding(2, 0)]] StructuredBuffer<GpuRtTri> tris : register(t1);
[[vk::binding(3, 0)]] RWStructuredBuffer<float4> out_radiance : register(u0);
[[vk::binding(4, 0)]] RWStructuredBuffer<float4> out_gbuf : register(u1);

uint wang_hash(uint seed) {
    seed = (seed ^ 61u) ^ (seed >> 16u);
    seed *= 9u;
    seed = seed ^ (seed >> 4u);
    seed *= 0x27d4eb2du;
    seed = seed ^ (seed >> 15u);
    return seed;
}

float rand01(inout uint state) {
    state = wang_hash(state);
    return float(state & 0x00FFFFFFu) / 16777216.0;
}

float3 sample_sky(float3 dir) {
    float t = saturate(dir.y * 0.5 + 0.5);
    float3 horizon = float3(0.14, 0.20, 0.30);
    float3 zenith  = float3(0.04, 0.07, 0.14);
    float sun = pow(max(dot(dir, normalize(cb.light_dir.xyz)), 0.0), 48.0);
    return lerp(horizon, zenith, t) + float3(1.0, 0.92, 0.78) * sun * 0.65;
}

float3 eval_checker(float2 uv, float scale, float3 base_col) {
    float2 cell = floor(uv * scale);
    float parity = fmod(abs(cell.x + cell.y), 2.0);
    float3 c_a = base_col;
    float3 c_b = base_col * float3(0.32, 0.36, 0.44);
    return (parity < 0.5) ? c_a : c_b;
}

void build_onb(float3 n, out float3 t, out float3 b) {
    float3 up = (abs(n.y) < 0.99) ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
    t = normalize(cross(up, n));
    b = cross(n, t);
}

bool trace_closest(float3 ro, float3 rd, float tmin, float tmax, out uint prim_idx, out float2 bary, out float hit_t) {
    RayDesc ray;
    ray.Origin = ro;
    ray.Direction = rd;
    ray.TMin = tmin;
    ray.TMax = tmax;

    RayQuery<RAY_FLAG_FORCE_OPAQUE> q;
    q.TraceRayInline(scene_tlas, RAY_FLAG_FORCE_OPAQUE, 0xFF, ray);
    while (q.Proceed()) {}

    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT) {
        prim_idx = q.CommittedPrimitiveIndex();
        bary = q.CommittedTriangleBarycentrics();
        hit_t = q.CommittedRayT();
        return true;
    }
    prim_idx = 0;
    bary = float2(0.0, 0.0);
    hit_t = 1e6;
    return false;
}

bool trace_shadow(float3 ro, float3 rd, float tmin, float tmax) {
    RayDesc ray;
    ray.Origin = ro;
    ray.Direction = rd;
    ray.TMin = tmin;
    ray.TMax = tmax;

    RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH> q;
    q.TraceRayInline(scene_tlas, RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH, 0xFF, ray);
    while (q.Proceed()) {}

    return q.CommittedStatus() == COMMITTED_TRIANGLE_HIT;
}

void shade_hit(
    uint prim_idx, float2 bary, float3 ro, float3 rd, float hit_t,
    out float3 hit_pos, out float3 N, out float3 albedo, out float metallic, out float roughness, out float reflectivity
) {
    GpuRtTri tri = tris[prim_idx];
    float w0 = 1.0 - bary.x - bary.y;
    float w1 = bary.x;
    float w2 = bary.y;

    hit_pos = ro + rd * hit_t;
    N = normalize(tri.n0.xyz * w0 + tri.n1.xyz * w1 + tri.n2.xyz * w2);
    if (dot(N, rd) > 0.0) {
        N = -N;
    }
    float2 uv = float2(
        tri.v0.w * w0 + tri.v1.w * w1 + tri.v2.w * w2,
        tri.n0.w * w0 + tri.n1.w * w1 + tri.n2.w * w2
    );
    albedo = eval_checker(uv, tri.pbr_params.w, tri.base_color.rgb);
    metallic = tri.pbr_params.x;
    roughness = clamp(tri.pbr_params.y, 0.06, 1.0);
    reflectivity = tri.pbr_params.z;
}

float3 eval_direct_pbr(float3 N, float3 V, float3 L, float3 albedo, float metallic, float roughness, float vis) {
    float ndotl = max(dot(N, L), 0.0);
    float3 H = normalize(L + V);
    float ndoth = max(dot(N, H), 0.0);
    float ndotv = max(dot(N, V), 0.0);

    float shininess = lerp(96.0, 8.0, roughness);
    float3 F0 = lerp(float3(0.04, 0.04, 0.04), albedo, metallic);
    float3 F = F0 + (1.0 - F0) * pow(1.0 - ndotv, 5.0);

    float3 diffuse = albedo * (1.0 - metallic) * ndotl * 0.90 * vis;
    float3 spec = F * pow(ndoth, shininess) * (1.45 - roughness * 0.75) * (ndotl > 0.0 ? vis : 0.0);
    float3 ambient = albedo * float3(0.14, 0.17, 0.22);
    return ambient + diffuse + spec;
}

[numthreads(8, 8, 1)]
void CSMain(uint3 tid : SV_DispatchThreadID) {
    uint width = cb.dims.x;
    uint height = cb.dims.y;
    if (tid.x >= width || tid.y >= height) {
        return;
    }

    uint pixel_idx = tid.y * width + tid.x;
    uint rng = wang_hash(pixel_idx * 1973u + uint(cb.cam_up.w) * 9277u + 17u);

    float ndc_x = ((float(tid.x) + 0.5) / float(width)) * 2.0 - 1.0;
    float ndc_y = 1.0 - ((float(tid.y) + 0.5) / float(height)) * 2.0;

    float tan_half_fov = cb.cam_pos.w;
    float aspect = cb.cam_fwd.w;
    float3 ro = cb.cam_pos.xyz;
    float3 rd = normalize(
        cb.cam_fwd.xyz +
        cb.cam_right.xyz * (ndc_x * aspect * tan_half_fov) +
        cb.cam_up.xyz * (ndc_y * tan_half_fov)
    );

    uint prim_idx;
    float2 bary;
    float hit_t;
    if (!trace_closest(ro, rd, 0.001, 100.0, prim_idx, bary, hit_t)) {
        out_radiance[pixel_idx] = float4(sample_sky(rd), 0.0);
        out_gbuf[pixel_idx] = float4(0.0, 0.0, 0.0, 100.0);
        return;
    }

    float3 hit_pos, N, albedo;
    float metallic, roughness, reflectivity;
    shade_hit(prim_idx, bary, ro, rd, hit_t, hit_pos, N, albedo, metallic, roughness, reflectivity);

    float3 L_base = normalize(cb.light_dir.xyz);
    float3 lt, lb;
    build_onb(L_base, lt, lb);
    float3 V = -rd;
    float3 R_base = reflect(rd, N);
    float3 rt, rb;
    build_onb(R_base, rt, rb);

    uint spp = max(cb.dims.z, 1u);
    float softness = cb.cam_right.w;
    float3 accum = float3(0.0, 0.0, 0.0);

    for (uint s = 0u; s < spp; ++s) {
        // 1. Hardware RT Soft Shadow Ray
        float jx = (rand01(rng) - 0.5) * 2.0 * softness;
        float jy = (rand01(rng) - 0.5) * 2.0 * softness;
        float3 L_jit = normalize(L_base + lt * jx + lb * jy);
        bool occluded = trace_shadow(hit_pos + N * 0.003, L_jit, 0.001, 50.0);
        float vis = occluded ? 0.0 : 1.0;

        float3 direct = eval_direct_pbr(N, V, L_base, albedo, metallic, roughness, vis);

        // 2. Hardware RT Reflection Ray
        float3 refl_col = float3(0.0, 0.0, 0.0);
        if (reflectivity > 0.01) {
            float rx = (rand01(rng) - 0.5) * roughness * 0.25;
            float ry = (rand01(rng) - 0.5) * roughness * 0.25;
            float3 R_dir = normalize(R_base + rt * rx + rb * ry);
            if (dot(R_dir, N) <= 0.0) {
                R_dir = R_base;
            }
            uint r_prim;
            float2 r_bary;
            float r_t;
            if (trace_closest(hit_pos + N * 0.003, R_dir, 0.001, 50.0, r_prim, r_bary, r_t)) {
                float3 r_pos, r_n, r_alb;
                float r_met, r_rough, r_refl;
                shade_hit(r_prim, r_bary, hit_pos + N * 0.003, R_dir, r_t, r_pos, r_n, r_alb, r_met, r_rough, r_refl);
                bool r_occ = trace_shadow(r_pos + r_n * 0.003, L_base, 0.001, 50.0);
                refl_col = eval_direct_pbr(r_n, -R_dir, L_base, r_alb, r_met, r_rough, r_occ ? 0.0 : 1.0);
            } else {
                refl_col = sample_sky(R_dir);
            }
        }

        float ndotv = max(dot(N, V), 0.0);
        float3 F0 = lerp(float3(0.04, 0.04, 0.04), albedo, metallic);
        float3 fresnel = F0 + (1.0 - F0) * pow(1.0 - ndotv, 5.0);
        float3 final_col = lerp(direct, refl_col, saturate(reflectivity * (0.35 + 0.65 * max(fresnel.r, max(fresnel.g, fresnel.b)))));
        accum += saturate(final_col);
    }

    accum /= float(spp);
    out_radiance[pixel_idx] = float4(accum, 1.0);
    out_gbuf[pixel_idx] = float4(N, hit_t);
}
