//! Pure-Rust SPIR-V 1.4 (`SPV_KHR_ray_query`) Compute Shader Emitter (`spirv_rt.rs`).
//!
//! Emits a 100% spec-compliant Vulkan 1.2 / SPIR-V 1.4 hardware Ray Query compute shader
//! (`LocalSize = 8x8x1`) matching `xuma-rt/shaders/xuma_rt_trace.hlsl` formula-for-formula:
//! - Primary ray against `VkAccelerationStructureKHR` (TLAS)
//! - Soft jittered RT shadow ray (`RAY_FLAG_FORCE_OPAQUE | TERMINATE_ON_FIRST_HIT`)
//! - Secondary RT reflection ray + reflected shadow ray
//! - Linear radiance output + G-Buffer (normal.xyz, hit_t) for the XUMA À-Trous Denoiser.
//!
//! Zero external compiler / Vulkan SDK required.

struct Spv {
    next_id: u32,
    caps: Vec<u32>,
    exts: Vec<u32>,
    imports: Vec<u32>,
    mem_model: Vec<u32>,
    entries: Vec<u32>,
    modes: Vec<u32>,
    decs: Vec<u32>,
    types: Vec<u32>,
    funcs: Vec<u32>,
}

impl Spv {
    fn new() -> Self {
        Self {
            next_id: 1,
            caps: Vec::new(),
            exts: Vec::new(),
            imports: Vec::new(),
            mem_model: Vec::new(),
            entries: Vec::new(),
            modes: Vec::new(),
            decs: Vec::new(),
            types: Vec::new(),
            funcs: Vec::new(),
        }
    }

    fn id(&mut self) -> u32 {
        let v = self.next_id;
        self.next_id += 1;
        v
    }

    fn push(buf: &mut Vec<u32>, op: u16, words: &[u32]) {
        buf.push((((words.len() + 1) as u32) << 16) | (op as u32));
        buf.extend_from_slice(words);
    }

    fn str_words(s: &str) -> Vec<u32> {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        while b.len() % 4 != 0 {
            b.push(0);
        }
        b.chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    fn dec(&mut self, target: u32, d: u32, extra: &[u32]) {
        let mut w = vec![target, d];
        w.extend_from_slice(extra);
        Self::push(&mut self.decs, 71, &w);
    }

    fn mdec(&mut self, st: u32, m: u32, d: u32, extra: &[u32]) {
        let mut w = vec![st, m, d];
        w.extend_from_slice(extra);
        Self::push(&mut self.decs, 72, &w);
    }

    fn finish(self) -> Vec<u32> {
        let mut out = vec![0x0723_0203, 0x0001_0400, 0x5855_4D41, self.next_id, 0];
        out.extend(self.caps);
        out.extend(self.exts);
        out.extend(self.imports);
        out.extend(self.mem_model);
        out.extend(self.entries);
        out.extend(self.modes);
        out.extend(self.decs);
        out.extend(self.types);
        out.extend(self.funcs);
        out
    }

    fn op(&mut self, opcode: u16, words: &[u32]) {
        Self::push(&mut self.funcs, opcode, words);
    }

    fn res(&mut self, opcode: u16, ty: u32, args: &[u32]) -> u32 {
        let r = self.id();
        let mut w = Vec::with_capacity(args.len() + 2);
        w.push(ty);
        w.push(r);
        w.extend_from_slice(args);
        Self::push(&mut self.funcs, opcode, &w);
        r
    }

    fn glsl(&mut self, glsl_ext: u32, ty: u32, inst: u32, args: &[u32]) -> u32 {
        let r = self.id();
        let mut w = Vec::with_capacity(args.len() + 4);
        w.push(ty);
        w.push(r);
        w.push(glsl_ext);
        w.push(inst);
        w.extend_from_slice(args);
        Self::push(&mut self.funcs, 12, &w); // OpExtInst
        r
    }
}

/// Emits the SPIR-V 1.4 `SPV_KHR_ray_query` hardware RT compute shader.
pub fn emit_rt_trace_spv() -> Vec<u32> {
    let mut s = Spv::new();

    // Capabilities & Extension
    Spv::push(&mut s.caps, 17, &[1]); // Shader
    Spv::push(&mut s.caps, 17, &[4472]); // RayQueryKHR
    Spv::push(&mut s.exts, 10, &Spv::str_words("SPV_KHR_ray_query"));

    let glsl = s.id();
    let mut imp = vec![glsl];
    imp.extend(Spv::str_words("GLSL.std.450"));
    Spv::push(&mut s.imports, 11, &imp);
    Spv::push(&mut s.mem_model, 14, &[0, 1]); // Logical, GLSL450

    // Basic Types
    let t_void = s.id();
    let t_bool = s.id();
    let t_bvec3 = s.id();
    let t_u32 = s.id();
    let t_i32 = s.id();
    let t_f32 = s.id();
    let t_v2 = s.id();
    let t_v3 = s.id();
    let t_v4 = s.id();
    let t_uvec3 = s.id();
    let t_uvec4 = s.id();
    let t_fn_void = s.id();
    let t_as = s.id();
    let t_rq = s.id();

    Spv::push(&mut s.types, 19, &[t_void]);
    Spv::push(&mut s.types, 20, &[t_bool]);
    Spv::push(&mut s.types, 23, &[t_bvec3, t_bool, 3]);
    Spv::push(&mut s.types, 21, &[t_u32, 32, 0]);
    Spv::push(&mut s.types, 21, &[t_i32, 32, 1]);
    Spv::push(&mut s.types, 22, &[t_f32, 32]);
    Spv::push(&mut s.types, 23, &[t_v2, t_f32, 2]);
    Spv::push(&mut s.types, 23, &[t_v3, t_f32, 3]);
    Spv::push(&mut s.types, 23, &[t_v4, t_f32, 4]);
    Spv::push(&mut s.types, 23, &[t_uvec3, t_u32, 3]);
    Spv::push(&mut s.types, 23, &[t_uvec4, t_u32, 4]);
    Spv::push(&mut s.types, 33, &[t_fn_void, t_void]);
    Spv::push(&mut s.types, 5341, &[t_as]); // OpTypeAccelerationStructureKHR
    Spv::push(&mut s.types, 4472, &[t_rq]); // OpTypeRayQueryKHR

    // Struct types:
    // 1. RtParams (Uniform, Block)
    let t_ubo = s.id();
    Spv::push(&mut s.types, 30, &[t_ubo, t_v4, t_v4, t_v4, t_v4, t_v4, t_uvec4]);
    s.dec(t_ubo, 2, &[]); // Block
    for i in 0..6u32 {
        s.mdec(t_ubo, i, 35, &[i * 16]);
    }

    // 2. GpuRtTri (8 x vec4 = 128 bytes)
    let t_tri = s.id();
    Spv::push(&mut s.types, 30, &[t_tri, t_v4, t_v4, t_v4, t_v4, t_v4, t_v4, t_v4, t_v4]);
    for i in 0..8u32 {
        s.mdec(t_tri, i, 35, &[i * 16]);
    }
    let t_rta_tri = s.id();
    Spv::push(&mut s.types, 29, &[t_rta_tri, t_tri]);
    s.dec(t_rta_tri, 6, &[128]); // ArrayStride 128
    let t_ssbo_tri = s.id();
    Spv::push(&mut s.types, 30, &[t_ssbo_tri, t_rta_tri]);
    s.dec(t_ssbo_tri, 2, &[]);
    s.mdec(t_ssbo_tri, 0, 35, &[0]);

    // 3. Out float4 SSBOs (radiance & gbuf)
    let t_rta_v4 = s.id();
    Spv::push(&mut s.types, 29, &[t_rta_v4, t_v4]);
    s.dec(t_rta_v4, 6, &[16]); // ArrayStride 16
    let t_ssbo_v4 = s.id();
    Spv::push(&mut s.types, 30, &[t_ssbo_v4, t_rta_v4]);
    s.dec(t_ssbo_v4, 2, &[]);
    s.mdec(t_ssbo_v4, 0, 35, &[0]);

    // Pointer types
    let t_ptr_in_uv3 = s.id();
    let t_ptr_ubo = s.id();
    let t_ptr_ubo_v4 = s.id();
    let t_ptr_ubo_uv4 = s.id();
    let t_ptr_as = s.id();
    let t_ptr_ssbo_tri = s.id();
    let t_ptr_ssbo_tri_v4 = s.id();
    let t_ptr_ssbo_v4_blk = s.id();
    let t_ptr_ssbo_v4 = s.id();
    let t_ptr_fn_rq = s.id();
    let t_ptr_fn_u32 = s.id();
    let t_ptr_fn_v3 = s.id();

    Spv::push(&mut s.types, 32, &[t_ptr_in_uv3, 1, t_uvec3]); // Input
    Spv::push(&mut s.types, 32, &[t_ptr_ubo, 2, t_ubo]); // Uniform
    Spv::push(&mut s.types, 32, &[t_ptr_ubo_v4, 2, t_v4]);
    Spv::push(&mut s.types, 32, &[t_ptr_ubo_uv4, 2, t_uvec4]);
    Spv::push(&mut s.types, 32, &[t_ptr_as, 0, t_as]); // UniformConstant
    Spv::push(&mut s.types, 32, &[t_ptr_ssbo_tri, 12, t_ssbo_tri]); // StorageBuffer
    Spv::push(&mut s.types, 32, &[t_ptr_ssbo_tri_v4, 12, t_v4]);
    Spv::push(&mut s.types, 32, &[t_ptr_ssbo_v4_blk, 12, t_ssbo_v4]);
    Spv::push(&mut s.types, 32, &[t_ptr_ssbo_v4, 12, t_v4]);
    Spv::push(&mut s.types, 32, &[t_ptr_fn_rq, 7, t_rq]); // Function
    Spv::push(&mut s.types, 32, &[t_ptr_fn_u32, 7, t_u32]);
    Spv::push(&mut s.types, 32, &[t_ptr_fn_v3, 7, t_v3]);

    // Constants
    let (u0, u1, u4, u5, u9, u15, u16, u17, u61, u255, u1973, u9277, u_mul, u_mask) = {
        let mut cu = |v: u32| -> u32 {
            let id = s.id();
            Spv::push(&mut s.types, 43, &[t_u32, id, v]);
            id
        };
        (
            cu(0), cu(1), cu(4), cu(5), cu(9), cu(15), cu(16), cu(17), cu(61), cu(0xFF),
            cu(1973), cu(9277), cu(0x27d4eb2d), cu(0x00FF_FFFF),
        )
    };
    let (i0, i1, i2, i3, i4, i5, i6, i7) = {
        let mut ci = |v: u32| -> u32 {
            let id = s.id();
            Spv::push(&mut s.types, 43, &[t_i32, id, v]);
            id
        };
        (ci(0), ci(1), ci(2), ci(3), ci(4), ci(5), ci(6), ci(7))
    };
    let (
        f0, f_0001, f_0003, f_001, f_004, f_006, f_007, f_014, f_017, f_020, f_022, f_025,
        f_030, f_032, f_035, f_036, f_044, f_05, f_065, f_075, f_078, f_090, f_092, f_099,
        f1, f_145, f2, f5, f8, f48, f50, f96, f100, f_inv24,
    ) = {
        let mut cf = |v: f32| -> u32 {
            let id = s.id();
            Spv::push(&mut s.types, 43, &[t_f32, id, v.to_bits()]);
            id
        };
        (
            cf(0.0), cf(0.001), cf(0.003), cf(0.01), cf(0.04), cf(0.06), cf(0.07), cf(0.14),
            cf(0.17), cf(0.20), cf(0.22), cf(0.25), cf(0.30), cf(0.32), cf(0.35), cf(0.36),
            cf(0.44), cf(0.5), cf(0.65), cf(0.75), cf(0.78), cf(0.90), cf(0.92), cf(0.99),
            cf(1.0), cf(1.45), cf(2.0), cf(5.0), cf(8.0), cf(48.0), cf(50.0), cf(96.0), cf(100.0),
            cf(1.0 / 16777216.0),
        )
    };

    let v3_zero = s.id();
    let v3_one = s.id();
    let v3_f04 = s.id();
    let v3_amb = s.id();
    let v3_hor = s.id();
    let v3_zen = s.id();
    let v3_sun = s.id();
    let v3_chk = s.id();
    let v3_up = s.id();
    let v3_rx = s.id();
    Spv::push(&mut s.types, 44, &[t_v3, v3_zero, f0, f0, f0]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_one, f1, f1, f1]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_f04, f_004, f_004, f_004]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_amb, f_014, f_017, f_022]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_hor, f_014, f_020, f_030]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_zen, f_004, f_007, f_014]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_sun, f1, f_092, f_078]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_chk, f_032, f_036, f_044]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_up, f0, f1, f0]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_rx, f1, f0, f0]);

    // Global variables
    let gl_gid = s.id();
    let v_ubo = s.id();
    let v_tlas = s.id();
    let v_tris = s.id();
    let v_rad = s.id();
    let v_gbuf = s.id();

    Spv::push(&mut s.types, 59, &[t_ptr_in_uv3, gl_gid, 1]);
    Spv::push(&mut s.types, 59, &[t_ptr_ubo, v_ubo, 2]);
    Spv::push(&mut s.types, 59, &[t_ptr_as, v_tlas, 0]);
    Spv::push(&mut s.types, 59, &[t_ptr_ssbo_tri, v_tris, 12]);
    Spv::push(&mut s.types, 59, &[t_ptr_ssbo_v4_blk, v_rad, 12]);
    Spv::push(&mut s.types, 59, &[t_ptr_ssbo_v4_blk, v_gbuf, 12]);

    s.dec(gl_gid, 11, &[28]); // BuiltIn GlobalInvocationId
    for (var, bind) in [(v_ubo, 0), (v_tlas, 1), (v_tris, 2), (v_rad, 3), (v_gbuf, 4)] {
        s.dec(var, 34, &[0]); // DescriptorSet 0
        s.dec(var, 33, &[bind]); // Binding
    }

    // Entry point (SPIR-V 1.4 requires ALL referenced globals in interface list!)
    let main_fn = s.id();
    let mut ep = vec![5, main_fn]; // GLCompute = 5
    ep.extend(Spv::str_words("main"));
    ep.extend_from_slice(&[gl_gid, v_ubo, v_tlas, v_tris, v_rad, v_gbuf]);
    Spv::push(&mut s.entries, 15, &ep);
    Spv::push(&mut s.modes, 16, &[main_fn, 17, 8, 8, 1]); // LocalSize 8x8x1

    // Helper macros for emitting common SPIR-V ops inside main_fn
    let emit_sky = |s: &mut Spv, dir: u32, l_base: u32| -> u32 {
        let dy = s.res(81, t_f32, &[dir, 1]);
        let t0 = s.res(133, t_f32, &[dy, f_05]);
        let t1 = s.res(129, t_f32, &[t0, f_05]);
        let t = s.glsl(glsl, t_f32, 43, &[t1, f0, f1]); // FClamp
        let vt = s.res(80, t_v3, &[t, t, t]);
        let base = s.glsl(glsl, t_v3, 46, &[v3_hor, v3_zen, vt]); // FMix
        let d = s.res(148, t_f32, &[dir, l_base]); // Dot
        let dm = s.glsl(glsl, t_f32, 40, &[d, f0]); // FMax
        let sun = s.glsl(glsl, t_f32, 26, &[dm, f48]); // Pow
        let sun_s = s.res(133, t_f32, &[sun, f_065]);
        let sun_c = s.res(142, t_v3, &[v3_sun, sun_s]); // VectorTimesScalar
        s.res(129, t_v3, &[base, sun_c])
    };

    let emit_wang = |s: &mut Spv, seed: u32| -> u32 {
        let a = s.res(198, t_u32, &[seed, u61]); // BitwiseXor
        let b = s.res(194, t_u32, &[seed, u16]); // ShiftRightLogical
        let c = s.res(198, t_u32, &[a, b]);
        let d = s.res(132, t_u32, &[c, u9]); // IMul
        let e = s.res(194, t_u32, &[d, u4]);
        let f = s.res(198, t_u32, &[d, e]);
        let g = s.res(132, t_u32, &[f, u_mul]);
        let h = s.res(194, t_u32, &[g, u15]);
        s.res(198, t_u32, &[g, h])
    };

    let emit_rand01 = |s: &mut Spv, rng_var: u32| -> u32 {
        let cur = s.res(61, t_u32, &[rng_var]);
        let nxt = emit_wang(s, cur);
        s.op(62, &[rng_var, nxt]);
        let masked = s.res(199, t_u32, &[nxt, u_mask]); // BitwiseAnd
        let flt = s.res(112, t_f32, &[masked]); // ConvertUToF
        s.res(133, t_f32, &[flt, f_inv24])
    };

    let emit_onb = |s: &mut Spv, n: u32| -> (u32, u32) {
        let ny = s.res(81, t_f32, &[n, 1]);
        let any = s.glsl(glsl, t_f32, 4, &[ny]); // FAbs
        let lt = s.res(184, t_bool, &[any, f_099]); // FOrdLessThan
        let lt3 = s.res(80, t_bvec3, &[lt, lt, lt]);
        let up = s.res(169, t_v3, &[lt3, v3_up, v3_rx]); // OpSelect
        let cr = s.glsl(glsl, t_v3, 68, &[up, n]); // Cross
        let t = s.glsl(glsl, t_v3, 69, &[cr]); // Normalize
        let b = s.glsl(glsl, t_v3, 68, &[n, t]);
        (t, b)
    };

    let emit_shade_hit = |s: &mut Spv, prim: u32, bary: u32, ro: u32, rd: u32, hit_t: u32| -> (u32, u32, u32, u32, u32, u32) {
        let ld_tri_v4 = |s: &mut Spv, field: u32| -> u32 {
            let p = s.res(65, t_ptr_ssbo_tri_v4, &[v_tris, i0, prim, field]);
            s.res(61, t_v4, &[p])
        };
        let tv0 = ld_tri_v4(s, i0);
        let tv1 = ld_tri_v4(s, i1);
        let tv2 = ld_tri_v4(s, i2);
        let tn0 = ld_tri_v4(s, i3);
        let tn1 = ld_tri_v4(s, i4);
        let tn2 = ld_tri_v4(s, i5);
        let tcol = ld_tri_v4(s, i6);
        let tpbr = ld_tri_v4(s, i7);

        let w1 = s.res(81, t_f32, &[bary, 0]);
        let w2 = s.res(81, t_f32, &[bary, 1]);
        let w12 = s.res(129, t_f32, &[w1, w2]);
        let w0 = s.res(131, t_f32, &[f1, w12]);

        let rdt = s.res(142, t_v3, &[rd, hit_t]);
        let hit_pos = s.res(129, t_v3, &[ro, rdt]);

        let n0 = s.res(79, t_v3, &[tn0, tn0, 0, 1, 2]);
        let n1 = s.res(79, t_v3, &[tn1, tn1, 0, 1, 2]);
        let n2 = s.res(79, t_v3, &[tn2, tn2, 0, 1, 2]);
        let nw0 = s.res(142, t_v3, &[n0, w0]);
        let nw1 = s.res(142, t_v3, &[n1, w1]);
        let nw2 = s.res(142, t_v3, &[n2, w2]);
        let nsum0 = s.res(129, t_v3, &[nw0, nw1]);
        let nsum = s.res(129, t_v3, &[nsum0, nw2]);
        let n_raw = s.glsl(glsl, t_v3, 69, &[nsum]);
        let n_dot_rd = s.res(148, t_f32, &[n_raw, rd]);
        let flip = s.res(186, t_bool, &[n_dot_rd, f0]); // FOrdGreaterThan
        let flip3 = s.res(80, t_bvec3, &[flip, flip, flip]);
        let neg_n = s.res(127, t_v3, &[n_raw]); // FNegate
        let n_fin = s.res(169, t_v3, &[flip3, neg_n, n_raw]);

        // UV interpolation
        let u0f = s.res(81, t_f32, &[tv0, 3]);
        let u1f = s.res(81, t_f32, &[tv1, 3]);
        let u2f = s.res(81, t_f32, &[tv2, 3]);
        let v0f = s.res(81, t_f32, &[tn0, 3]);
        let v1f = s.res(81, t_f32, &[tn1, 3]);
        let v2f = s.res(81, t_f32, &[tn2, 3]);
        let uu0 = s.res(133, t_f32, &[u0f, w0]);
        let uu1 = s.res(133, t_f32, &[u1f, w1]);
        let uu2 = s.res(133, t_f32, &[u2f, w2]);
        let uu01 = s.res(129, t_f32, &[uu0, uu1]);
        let uv_u = s.res(129, t_f32, &[uu01, uu2]);
        let vv0 = s.res(133, t_f32, &[v0f, w0]);
        let vv1 = s.res(133, t_f32, &[v1f, w1]);
        let vv2 = s.res(133, t_f32, &[v2f, w2]);
        let vv01 = s.res(129, t_f32, &[vv0, vv1]);
        let uv_v = s.res(129, t_f32, &[vv01, vv2]);

        // Checkerboard albedo
        let scale = s.res(81, t_f32, &[tpbr, 3]);
        let su = s.res(133, t_f32, &[uv_u, scale]);
        let sv = s.res(133, t_f32, &[uv_v, scale]);
        let cu = s.glsl(glsl, t_f32, 8, &[su]); // Floor
        let cv = s.glsl(glsl, t_f32, 8, &[sv]); // Floor
        let csum = s.res(129, t_f32, &[cu, cv]);
        let cabs = s.glsl(glsl, t_f32, 4, &[csum]); // FAbs
        let par = s.res(141, t_f32, &[cabs, f2]); // FMod
        let is_a = s.res(184, t_bool, &[par, f_05]);
        let is_a3 = s.res(80, t_bvec3, &[is_a, is_a, is_a]);
        let base_rgb = s.res(79, t_v3, &[tcol, tcol, 0, 1, 2]);
        let dark_rgb = s.res(133, t_v3, &[base_rgb, v3_chk]);
        let albedo = s.res(169, t_v3, &[is_a3, base_rgb, dark_rgb]);

        let met = s.res(81, t_f32, &[tpbr, 0]);
        let r_raw = s.res(81, t_f32, &[tpbr, 1]);
        let rough = s.glsl(glsl, t_f32, 43, &[r_raw, f_006, f1]);
        let refl = s.res(81, t_f32, &[tpbr, 2]);
        (hit_pos, n_fin, albedo, met, rough, refl)
    };

    let emit_direct_pbr = |s: &mut Spv, n: u32, v: u32, l: u32, albedo: u32, met: u32, rough: u32, vis: u32| -> u32 {
        let ndl_r = s.res(148, t_f32, &[n, l]);
        let ndotl = s.glsl(glsl, t_f32, 40, &[ndl_r, f0]);
        let lv = s.res(129, t_v3, &[l, v]);
        let h = s.glsl(glsl, t_v3, 69, &[lv]);
        let ndh_r = s.res(148, t_f32, &[n, h]);
        let ndoth = s.glsl(glsl, t_f32, 40, &[ndh_r, f0]);
        let ndv_r = s.res(148, t_f32, &[n, v]);
        let ndotv = s.glsl(glsl, t_f32, 40, &[ndv_r, f0]);

        let shin = s.glsl(glsl, t_f32, 46, &[f96, f8, rough]);
        let vm = s.res(80, t_v3, &[met, met, met]);
        let f0_c = s.glsl(glsl, t_v3, 46, &[v3_f04, albedo, vm]);
        let omv = s.res(131, t_f32, &[f1, ndotv]);
        let fres = s.glsl(glsl, t_f32, 26, &[omv, f5]);
        let omf0 = s.res(131, t_v3, &[v3_one, f0_c]);
        let f_add = s.res(142, t_v3, &[omf0, fres]);
        let f_col = s.res(129, t_v3, &[f0_c, f_add]);

        let omm = s.res(131, t_f32, &[f1, met]);
        let d_s0 = s.res(133, t_f32, &[omm, ndotl]);
        let d_s1 = s.res(133, t_f32, &[d_s0, f_090]);
        let d_s = s.res(133, t_f32, &[d_s1, vis]);
        let diff = s.res(142, t_v3, &[albedo, d_s]);

        let sp_p = s.glsl(glsl, t_f32, 26, &[ndoth, shin]);
        let r75 = s.res(133, t_f32, &[rough, f_075]);
        let r_fac = s.res(131, t_f32, &[f_145, r75]);
        let sp_0 = s.res(133, t_f32, &[sp_p, r_fac]);
        let pos_l = s.res(186, t_bool, &[ndotl, f0]);
        let vis_l = s.res(169, t_f32, &[pos_l, vis, f0]);
        let sp_s = s.res(133, t_f32, &[sp_0, vis_l]);
        let spec = s.res(142, t_v3, &[f_col, sp_s]);

        let amb = s.res(133, t_v3, &[albedo, v3_amb]);
        let a_d = s.res(129, t_v3, &[amb, diff]);
        s.res(129, t_v3, &[a_d, spec])
    };

    // Helper: trace_closest using a RayQueryKHR local variable
    let emit_trace_loop = |s: &mut Spv, rq_var: u32, accel: u32, flags: u32, ro: u32, rd: u32, tmin: u32, tmax: u32| {
        s.op(4473, &[rq_var, accel, flags, u255, ro, tmin, rd, tmax]); // OpRayQueryInitializeKHR
        let l_hdr = s.id();
        let l_cnt = s.id();
        let l_mrg = s.id();
        s.op(249, &[l_hdr]); // OpBranch
        s.op(248, &[l_hdr]); // OpLabel
        let proceed = s.res(4477, t_bool, &[rq_var]); // OpRayQueryProceedKHR
        s.op(246, &[l_mrg, l_cnt, 0]); // OpLoopMerge MUST immediately precede branch!
        s.op(250, &[proceed, l_cnt, l_mrg]); // OpBranchConditional
        s.op(248, &[l_cnt]);
        s.op(249, &[l_hdr]);
        s.op(248, &[l_mrg]);
    };

    // === FUNCTION main ===
    s.op(54, &[t_void, main_fn, 0, t_fn_void]);
    let entry_lbl = s.id();
    s.op(248, &[entry_lbl]);

    // Local Function variables (MUST appear first in entry block!)
    let rq_prim = s.res(59, t_ptr_fn_rq, &[7]);
    let rq_shad = s.res(59, t_ptr_fn_rq, &[7]);
    let rq_refl = s.res(59, t_ptr_fn_rq, &[7]);
    let rq_rshd = s.res(59, t_ptr_fn_rq, &[7]);
    let v_rng = s.res(59, t_ptr_fn_u32, &[7]);
    let v_s = s.res(59, t_ptr_fn_u32, &[7]);
    let v_acc = s.res(59, t_ptr_fn_v3, &[7]);
    let v_rc = s.res(59, t_ptr_fn_v3, &[7]);

    // Load GlobalInvocationID & UBO
    let gid = s.res(61, t_uvec3, &[gl_gid]);
    let tx = s.res(81, t_u32, &[gid, 0]);
    let ty = s.res(81, t_u32, &[gid, 1]);

    let p_dims = s.res(65, t_ptr_ubo_uv4, &[v_ubo, i5]);
    let dims = s.res(61, t_uvec4, &[p_dims]);
    let w_u = s.res(81, t_u32, &[dims, 0]);
    let h_u = s.res(81, t_u32, &[dims, 1]);
    let spp_raw = s.res(81, t_u32, &[dims, 2]);

    let oob_x = s.res(174, t_bool, &[tx, w_u]); // UGreaterThanEqual
    let oob_y = s.res(174, t_bool, &[ty, h_u]);
    let oob = s.res(166, t_bool, &[oob_x, oob_y]); // LogicalOr
    let l_ret = s.id();
    let l_body = s.id();
    s.op(247, &[l_body, 0]); // OpSelectionMerge
    s.op(250, &[oob, l_ret, l_body]);
    s.op(248, &[l_ret]);
    s.op(253, &[]); // OpReturn
    s.op(248, &[l_body]);

    // Load UBO vectors
    let ld_ubo = |s: &mut Spv, idx: u32| -> u32 {
        let p = s.res(65, t_ptr_ubo_v4, &[v_ubo, idx]);
        s.res(61, t_v4, &[p])
    };
    let u_cpos = ld_ubo(&mut s, i0);
    let u_cfwd = ld_ubo(&mut s, i1);
    let u_crgt = ld_ubo(&mut s, i2);
    let u_cup = ld_ubo(&mut s, i3);
    let u_ldir = ld_ubo(&mut s, i4);

    let accel = s.res(61, t_as, &[v_tlas]);

    // pixel_idx = ty * width + tx
    let ty_w = s.res(132, t_u32, &[ty, w_u]);
    let pix_idx = s.res(128, t_u32, &[ty_w, tx]);

    // rng = wang_hash(pix_idx * 1973 + uint(cam_up.w) * 9277 + 17)
    let seed_f = s.res(81, t_f32, &[u_cup, 3]);
    let seed_u = s.res(109, t_u32, &[seed_f]); // ConvertFToU
    let r0 = s.res(132, t_u32, &[pix_idx, u1973]);
    let r1 = s.res(132, t_u32, &[seed_u, u9277]);
    let r2 = s.res(128, t_u32, &[r0, r1]);
    let r3 = s.res(128, t_u32, &[r2, u17]);
    let rng0 = emit_wang(&mut s, r3);
    s.op(62, &[v_rng, rng0]);

    // Primary ray direction
    let ftx = s.res(112, t_f32, &[tx]);
    let fty = s.res(112, t_f32, &[ty]);
    let fw = s.res(112, t_f32, &[w_u]);
    let fh = s.res(112, t_f32, &[h_u]);
    let px = s.res(129, t_f32, &[ftx, f_05]);
    let py = s.res(129, t_f32, &[fty, f_05]);
    let ux = s.res(136, t_f32, &[px, fw]); // FDiv
    let uy = s.res(136, t_f32, &[py, fh]);
    let ux2 = s.res(133, t_f32, &[ux, f2]);
    let ndc_x = s.res(131, t_f32, &[ux2, f1]);
    let uy2 = s.res(133, t_f32, &[uy, f2]);
    let ndc_y = s.res(131, t_f32, &[f1, uy2]);

    let tan_hf = s.res(81, t_f32, &[u_cpos, 3]);
    let aspect = s.res(81, t_f32, &[u_cfwd, 3]);
    let softness = s.res(81, t_f32, &[u_crgt, 3]);
    let ro = s.res(79, t_v3, &[u_cpos, u_cpos, 0, 1, 2]);
    let cfwd = s.res(79, t_v3, &[u_cfwd, u_cfwd, 0, 1, 2]);
    let crgt = s.res(79, t_v3, &[u_crgt, u_crgt, 0, 1, 2]);
    let cup = s.res(79, t_v3, &[u_cup, u_cup, 0, 1, 2]);
    let l_raw = s.res(79, t_v3, &[u_ldir, u_ldir, 0, 1, 2]);
    let l_base = s.glsl(glsl, t_v3, 69, &[l_raw]);

    let sx0 = s.res(133, t_f32, &[ndc_x, aspect]);
    let sx = s.res(133, t_f32, &[sx0, tan_hf]);
    let sy = s.res(133, t_f32, &[ndc_y, tan_hf]);
    let rx_v = s.res(142, t_v3, &[crgt, sx]);
    let ry_v = s.res(142, t_v3, &[cup, sy]);
    let rd0 = s.res(129, t_v3, &[cfwd, rx_v]);
    let rd1 = s.res(129, t_v3, &[rd0, ry_v]);
    let rd = s.glsl(glsl, t_v3, 69, &[rd1]);

    // Trace primary ray
    emit_trace_loop(&mut s, rq_prim, accel, u1, ro, rd, f_0001, f100);
    let hit_ty = s.res(4479, t_u32, &[rq_prim, u1]); // OpRayQueryGetIntersectionTypeKHR
    let is_hit = s.res(170, t_bool, &[hit_ty, u1]); // IEqual (1 = CommittedTriangleHit)

    let l_hit = s.id();
    let l_miss = s.id();
    let l_done = s.id();
    s.op(247, &[l_done, 0]);
    s.op(250, &[is_hit, l_hit, l_miss]);

    // Miss branch: write sky & gbuf(0,0,0,100)
    s.op(248, &[l_miss]);
    let sky = emit_sky(&mut s, rd, l_base);
    let sky_x = s.res(81, t_f32, &[sky, 0]);
    let sky_y = s.res(81, t_f32, &[sky, 1]);
    let sky_z = s.res(81, t_f32, &[sky, 2]);
    let sky4 = s.res(80, t_v4, &[sky_x, sky_y, sky_z, f0]);
    let gb_miss = s.res(80, t_v4, &[f0, f0, f0, f100]);
    let p_rm = s.res(65, t_ptr_ssbo_v4, &[v_rad, i0, pix_idx]);
    let p_gm = s.res(65, t_ptr_ssbo_v4, &[v_gbuf, i0, pix_idx]);
    s.op(62, &[p_rm, sky4]);
    s.op(62, &[p_gm, gb_miss]);
    s.op(249, &[l_done]);

    // Hit branch
    s.op(248, &[l_hit]);
    let prim_idx = s.res(6023, t_u32, &[rq_prim, u1]); // OpRayQueryGetIntersectionPrimitiveIndexKHR
    let bary = s.res(6024, t_v2, &[rq_prim, u1]); // OpRayQueryGetIntersectionBarycentricsKHR
    let hit_t = s.res(6018, t_f32, &[rq_prim, u1]); // OpRayQueryGetIntersectionTKHR

    let (hit_pos, n_vec, albedo, met, rough, refl) =
        emit_shade_hit(&mut s, prim_idx, bary, ro, rd, hit_t);
    let (lt, lb) = emit_onb(&mut s, l_base);
    let v_vec = s.res(127, t_v3, &[rd]);
    let r_base = s.glsl(glsl, t_v3, 71, &[rd, n_vec]); // Reflect
    let (rt, rb) = emit_onb(&mut s, r_base);

    let spp = s.glsl(glsl, t_u32, 41, &[spp_raw, u1]); // UMax
    let n_eps = s.res(142, t_v3, &[n_vec, f_0003]);
    let hit_orig = s.res(129, t_v3, &[hit_pos, n_eps]);

    s.op(62, &[v_acc, v3_zero]);
    s.op(62, &[v_s, u0]);

    // SPP loop
    let ls_hdr = s.id();
    let ls_body = s.id();
    let ls_cont = s.id();
    let ls_mrg = s.id();
    s.op(249, &[ls_hdr]);
    s.op(248, &[ls_hdr]);
    let cur_s = s.res(61, t_u32, &[v_s]);
    let s_lt = s.res(176, t_bool, &[cur_s, spp]); // ULessThan
    s.op(246, &[ls_mrg, ls_cont, 0]); // OpLoopMerge MUST immediately precede branch!
    s.op(250, &[s_lt, ls_body, ls_mrg]);

    s.op(248, &[ls_body]);

    // 1. Hardware RT Soft Shadow Ray
    let jx0 = emit_rand01(&mut s, v_rng);
    let jx1 = s.res(131, t_f32, &[jx0, f_05]);
    let jx2 = s.res(133, t_f32, &[jx1, f2]);
    let jx = s.res(133, t_f32, &[jx2, softness]);
    let jy0 = emit_rand01(&mut s, v_rng);
    let jy1 = s.res(131, t_f32, &[jy0, f_05]);
    let jy2 = s.res(133, t_f32, &[jy1, f2]);
    let jy = s.res(133, t_f32, &[jy2, softness]);
    let ltx = s.res(142, t_v3, &[lt, jx]);
    let lby = s.res(142, t_v3, &[lb, jy]);
    let lj0 = s.res(129, t_v3, &[l_base, ltx]);
    let lj1 = s.res(129, t_v3, &[lj0, lby]);
    let l_jit = s.glsl(glsl, t_v3, 69, &[lj1]);

    emit_trace_loop(&mut s, rq_shad, accel, u5, hit_orig, l_jit, f_0001, f50);
    let sh_ty = s.res(4479, t_u32, &[rq_shad, u1]);
    let sh_occ = s.res(170, t_bool, &[sh_ty, u1]);
    let vis = s.res(169, t_f32, &[sh_occ, f0, f1]);

    let direct = emit_direct_pbr(&mut s, n_vec, v_vec, l_base, albedo, met, rough, vis);

    // 2. Hardware RT Reflection Ray
    s.op(62, &[v_rc, v3_zero]);
    let do_refl = s.res(186, t_bool, &[refl, f_001]);
    let lr_yes = s.id();
    let lr_end = s.id();
    s.op(247, &[lr_end, 0]);
    s.op(250, &[do_refl, lr_yes, lr_end]);

    s.op(248, &[lr_yes]);
    let rx0 = emit_rand01(&mut s, v_rng);
    let rx1 = s.res(131, t_f32, &[rx0, f_05]);
    let rx2 = s.res(133, t_f32, &[rx1, rough]);
    let rx = s.res(133, t_f32, &[rx2, f_025]);
    let ry0 = emit_rand01(&mut s, v_rng);
    let ry1 = s.res(131, t_f32, &[ry0, f_05]);
    let ry2 = s.res(133, t_f32, &[ry1, rough]);
    let ry = s.res(133, t_f32, &[ry2, f_025]);
    let rtx = s.res(142, t_v3, &[rt, rx]);
    let rby = s.res(142, t_v3, &[rb, ry]);
    let rj0 = s.res(129, t_v3, &[r_base, rtx]);
    let rj1 = s.res(129, t_v3, &[rj0, rby]);
    let r_jit = s.glsl(glsl, t_v3, 69, &[rj1]);
    let r_dn = s.res(148, t_f32, &[r_jit, n_vec]);
    let r_bad = s.res(188, t_bool, &[r_dn, f0]); // FOrdLessThanEqual
    let r_bad3 = s.res(80, t_bvec3, &[r_bad, r_bad, r_bad]);
    let r_dir = s.res(169, t_v3, &[r_bad3, r_base, r_jit]);

    emit_trace_loop(&mut s, rq_refl, accel, u1, hit_orig, r_dir, f_0001, f50);
    let rf_ty = s.res(4479, t_u32, &[rq_refl, u1]);
    let rf_hit = s.res(170, t_bool, &[rf_ty, u1]);
    let lrf_hit = s.id();
    let lrf_miss = s.id();
    let lrf_mrg = s.id();
    s.op(247, &[lrf_mrg, 0]);
    s.op(250, &[rf_hit, lrf_hit, lrf_miss]);

    s.op(248, &[lrf_hit]);
    let r_prim = s.res(6023, t_u32, &[rq_refl, u1]);
    let r_bary = s.res(6024, t_v2, &[rq_refl, u1]);
    let r_t = s.res(6018, t_f32, &[rq_refl, u1]);
    let (r_pos, r_n, r_alb, r_met, r_rough, _r_refl) =
        emit_shade_hit(&mut s, r_prim, r_bary, hit_orig, r_dir, r_t);
    let rn_eps = s.res(142, t_v3, &[r_n, f_0003]);
    let r_orig = s.res(129, t_v3, &[r_pos, rn_eps]);
    emit_trace_loop(&mut s, rq_rshd, accel, u5, r_orig, l_base, f_0001, f50);
    let rsh_ty = s.res(4479, t_u32, &[rq_rshd, u1]);
    let rsh_occ = s.res(170, t_bool, &[rsh_ty, u1]);
    let r_vis = s.res(169, t_f32, &[rsh_occ, f0, f1]);
    let neg_rdir = s.res(127, t_v3, &[r_dir]);
    let r_col = emit_direct_pbr(&mut s, r_n, neg_rdir, l_base, r_alb, r_met, r_rough, r_vis);
    s.op(62, &[v_rc, r_col]);
    s.op(249, &[lrf_mrg]);

    s.op(248, &[lrf_miss]);
    let r_sky = emit_sky(&mut s, r_dir, l_base);
    s.op(62, &[v_rc, r_sky]);
    s.op(249, &[lrf_mrg]);

    s.op(248, &[lrf_mrg]);
    s.op(249, &[lr_end]);

    s.op(248, &[lr_end]);
    let refl_col = s.res(61, t_v3, &[v_rc]);

    // Fresnel blend between direct and reflection
    let ndv_r = s.res(148, t_f32, &[n_vec, v_vec]);
    let ndotv = s.glsl(glsl, t_f32, 40, &[ndv_r, f0]);
    let vm = s.res(80, t_v3, &[met, met, met]);
    let f0_c = s.glsl(glsl, t_v3, 46, &[v3_f04, albedo, vm]);
    let omv = s.res(131, t_f32, &[f1, ndotv]);
    let fres = s.glsl(glsl, t_f32, 26, &[omv, f5]);
    let omf0 = s.res(131, t_v3, &[v3_one, f0_c]);
    let f_add = s.res(142, t_v3, &[omf0, fres]);
    let f_v = s.res(129, t_v3, &[f0_c, f_add]);
    let fr = s.res(81, t_f32, &[f_v, 0]);
    let fg = s.res(81, t_f32, &[f_v, 1]);
    let fb = s.res(81, t_f32, &[f_v, 2]);
    let fgb = s.glsl(glsl, t_f32, 40, &[fg, fb]);
    let fmax = s.glsl(glsl, t_f32, 40, &[fr, fgb]);
    let f65 = s.res(133, t_f32, &[fmax, f_065]);
    let f_term = s.res(129, t_f32, &[f_035, f65]);
    let mix_r = s.res(133, t_f32, &[refl, f_term]);
    let mix_c = s.glsl(glsl, t_f32, 43, &[mix_r, f0, f1]);
    let vmix = s.res(80, t_v3, &[mix_c, mix_c, mix_c]);
    let fin = s.glsl(glsl, t_v3, 46, &[direct, refl_col, vmix]);
    let fin_sat = s.glsl(glsl, t_v3, 43, &[fin, v3_zero, v3_one]);

    let old_acc = s.res(61, t_v3, &[v_acc]);
    let new_acc = s.res(129, t_v3, &[old_acc, fin_sat]);
    s.op(62, &[v_acc, new_acc]);
    s.op(249, &[ls_cont]);

    s.op(248, &[ls_cont]);
    let next_s = s.res(128, t_u32, &[cur_s, u1]);
    s.op(62, &[v_s, next_s]);
    s.op(249, &[ls_hdr]);

    // End SPP loop -> write radiance & gbuf
    s.op(248, &[ls_mrg]);
    let tot_acc = s.res(61, t_v3, &[v_acc]);
    let fspp = s.res(112, t_f32, &[spp]);
    let inv_spp = s.res(136, t_f32, &[f1, fspp]);
    let avg = s.res(142, t_v3, &[tot_acc, inv_spp]);

    let ax = s.res(81, t_f32, &[avg, 0]);
    let ay = s.res(81, t_f32, &[avg, 1]);
    let az = s.res(81, t_f32, &[avg, 2]);
    let rad4 = s.res(80, t_v4, &[ax, ay, az, f1]);
    let nx = s.res(81, t_f32, &[n_vec, 0]);
    let ny = s.res(81, t_f32, &[n_vec, 1]);
    let nz = s.res(81, t_f32, &[n_vec, 2]);
    let gb4 = s.res(80, t_v4, &[nx, ny, nz, hit_t]);

    let p_rh = s.res(65, t_ptr_ssbo_v4, &[v_rad, i0, pix_idx]);
    let p_gh = s.res(65, t_ptr_ssbo_v4, &[v_gbuf, i0, pix_idx]);
    s.op(62, &[p_rh, rad4]);
    s.op(62, &[p_gh, gb4]);
    s.op(249, &[l_done]);

    s.op(248, &[l_done]);
    s.op(253, &[]); // OpReturn
    s.op(56, &[]); // OpFunctionEnd

    s.finish()
}

/// Emits a pure-Rust SPIR-V 1.4 GPU Compute Shader for the 5x5 Edge-Stopping À-Trous Denoiser
/// (1:1 parity with `xuma-rt/shaders/xuma_rt_denoise.hlsl`).
pub fn emit_rt_denoise_spv() -> Vec<u32> {
    let mut s = Spv::new();

    Spv::push(&mut s.caps, 17, &[1]); // Shader
    let glsl = s.id();
    let mut imp = vec![glsl];
    imp.extend(Spv::str_words("GLSL.std.450"));
    Spv::push(&mut s.imports, 11, &imp);
    Spv::push(&mut s.mem_model, 14, &[0, 1]);

    let t_void = s.id();
    let t_bool = s.id();
    let t_u32 = s.id();
    let t_i32 = s.id();
    let t_f32 = s.id();
    let t_v3 = s.id();
    let t_v4 = s.id();
    let t_uvec3 = s.id();
    let t_fn = s.id();

    Spv::push(&mut s.types, 19, &[t_void]);
    Spv::push(&mut s.types, 20, &[t_bool]);
    Spv::push(&mut s.types, 21, &[t_u32, 32, 0]);
    Spv::push(&mut s.types, 21, &[t_i32, 32, 1]);
    Spv::push(&mut s.types, 22, &[t_f32, 32]);
    Spv::push(&mut s.types, 23, &[t_v3, t_f32, 3]);
    Spv::push(&mut s.types, 23, &[t_v4, t_f32, 4]);
    Spv::push(&mut s.types, 23, &[t_uvec3, t_u32, 3]);
    Spv::push(&mut s.types, 33, &[t_fn, t_void]);

    // UBO: DenoiseParams { u32 width, u32 height, i32 step_size, f32 sigma_col_sq, f32 sigma_norm, f32 sigma_depth }
    let t_ubo = s.id();
    Spv::push(&mut s.types, 30, &[t_ubo, t_u32, t_u32, t_i32, t_f32, t_f32, t_f32]);
    s.dec(t_ubo, 2, &[]);
    for i in 0..6u32 {
        s.mdec(t_ubo, i, 35, &[i * 4]);
    }

    let t_rta_v4 = s.id();
    Spv::push(&mut s.types, 29, &[t_rta_v4, t_v4]);
    s.dec(t_rta_v4, 6, &[16]);
    let t_ssbo_v4 = s.id();
    Spv::push(&mut s.types, 30, &[t_ssbo_v4, t_rta_v4]);
    s.dec(t_ssbo_v4, 2, &[]);
    s.mdec(t_ssbo_v4, 0, 35, &[0]);

    let t_ptr_in = s.id();
    let t_ptr_ubo = s.id();
    let t_ptr_ubo_u = s.id();
    let t_ptr_ubo_i = s.id();
    let t_ptr_ubo_f = s.id();
    let t_ptr_ssbo_blk = s.id();
    let t_ptr_ssbo_v4 = s.id();
    let t_ptr_fn_v3 = s.id();
    let t_ptr_fn_f = s.id();
    let t_ptr_fn_i = s.id();

    Spv::push(&mut s.types, 32, &[t_ptr_in, 1, t_uvec3]);
    Spv::push(&mut s.types, 32, &[t_ptr_ubo, 2, t_ubo]);
    Spv::push(&mut s.types, 32, &[t_ptr_ubo_u, 2, t_u32]);
    Spv::push(&mut s.types, 32, &[t_ptr_ubo_i, 2, t_i32]);
    Spv::push(&mut s.types, 32, &[t_ptr_ubo_f, 2, t_f32]);
    Spv::push(&mut s.types, 32, &[t_ptr_ssbo_blk, 12, t_ssbo_v4]);
    Spv::push(&mut s.types, 32, &[t_ptr_ssbo_v4, 12, t_v4]);
    Spv::push(&mut s.types, 32, &[t_ptr_fn_v3, 7, t_v3]);
    Spv::push(&mut s.types, 32, &[t_ptr_fn_f, 7, t_f32]);
    Spv::push(&mut s.types, 32, &[t_ptr_fn_i, 7, t_i32]);

    let (i_m2, i0, i1, i2, i3, i4, i5) = {
        let mut ci = |v: i32| -> u32 {
            let id = s.id();
            Spv::push(&mut s.types, 43, &[t_i32, id, v as u32]);
            id
        };
        (ci(-2), ci(0), ci(1), ci(2), ci(3), ci(4), ci(5))
    };
    let (f0, f_1e6, f_1e5, f_1e4, f_001, f_k2, f_k1, f1, f99) = {
        let mut cf = |v: f32| -> u32 {
            let id = s.id();
            Spv::push(&mut s.types, 43, &[t_f32, id, v.to_bits()]);
            id
        };
        (cf(0.0), cf(1e-6), cf(1e-5), cf(1e-4), cf(0.01), cf(1.0 / 6.0), cf(2.0 / 3.0), cf(1.0), cf(99.0))
    };
    let v3_zero = s.id();
    Spv::push(&mut s.types, 44, &[t_v3, v3_zero, f0, f0, f0]);

    let gl_gid = s.id();
    let v_ubo = s.id();
    let v_src = s.id();
    let v_gbuf = s.id();
    let v_dst = s.id();
    Spv::push(&mut s.types, 59, &[t_ptr_in, gl_gid, 1]);
    Spv::push(&mut s.types, 59, &[t_ptr_ubo, v_ubo, 2]);
    Spv::push(&mut s.types, 59, &[t_ptr_ssbo_blk, v_src, 12]);
    Spv::push(&mut s.types, 59, &[t_ptr_ssbo_blk, v_gbuf, 12]);
    Spv::push(&mut s.types, 59, &[t_ptr_ssbo_blk, v_dst, 12]);

    s.dec(gl_gid, 11, &[28]);
    for (var, bind) in [(v_ubo, 0), (v_src, 1), (v_gbuf, 2), (v_dst, 3)] {
        s.dec(var, 34, &[0]);
        s.dec(var, 33, &[bind]);
    }

    let main_fn = s.id();
    let mut ep = vec![5, main_fn];
    ep.extend(Spv::str_words("main"));
    ep.extend_from_slice(&[gl_gid, v_ubo, v_src, v_gbuf, v_dst]);
    Spv::push(&mut s.entries, 15, &ep);
    Spv::push(&mut s.modes, 16, &[main_fn, 17, 8, 8, 1]);

    s.op(54, &[t_void, main_fn, 0, t_fn]);
    let l_entry = s.id();
    s.op(248, &[l_entry]);

    let v_sum = s.res(59, t_ptr_fn_v3, &[7]);
    let v_wsum = s.res(59, t_ptr_fn_f, &[7]);
    let v_dy = s.res(59, t_ptr_fn_i, &[7]);
    let v_dx = s.res(59, t_ptr_fn_i, &[7]);

    let gid = s.res(61, t_uvec3, &[gl_gid]);
    let tx = s.res(81, t_u32, &[gid, 0]);
    let ty = s.res(81, t_u32, &[gid, 1]);

    let p_w = s.res(65, t_ptr_ubo_u, &[v_ubo, i0]);
    let p_h = s.res(65, t_ptr_ubo_u, &[v_ubo, i1]);
    let p_st = s.res(65, t_ptr_ubo_i, &[v_ubo, i2]);
    let p_sc = s.res(65, t_ptr_ubo_f, &[v_ubo, i3]);
    let p_sn = s.res(65, t_ptr_ubo_f, &[v_ubo, i4]);
    let p_sd = s.res(65, t_ptr_ubo_f, &[v_ubo, i5]);
    let w_u = s.res(61, t_u32, &[p_w]);
    let h_u = s.res(61, t_u32, &[p_h]);
    let step_i = s.res(61, t_i32, &[p_st]);
    let sc_raw = s.res(61, t_f32, &[p_sc]);
    let sig_n = s.res(61, t_f32, &[p_sn]);
    let sd_raw = s.res(61, t_f32, &[p_sd]);
    let sig_c = s.glsl(glsl, t_f32, 40, &[sc_raw, f_1e5]);
    let sig_d = s.glsl(glsl, t_f32, 40, &[sd_raw, f_1e4]);

    let oob_x = s.res(174, t_bool, &[tx, w_u]);
    let oob_y = s.res(174, t_bool, &[ty, h_u]);
    let oob = s.res(166, t_bool, &[oob_x, oob_y]);
    let l_ret0 = s.id();
    let l_ok = s.id();
    s.op(247, &[l_ok, 0]);
    s.op(250, &[oob, l_ret0, l_ok]);
    s.op(248, &[l_ret0]);
    s.op(253, &[]);
    s.op(248, &[l_ok]);

    let ty_w = s.res(132, t_u32, &[ty, w_u]);
    let idx = s.res(128, t_u32, &[ty_w, tx]);
    let p_cp = s.res(65, t_ptr_ssbo_v4, &[v_src, i0, idx]);
    let p_gp = s.res(65, t_ptr_ssbo_v4, &[v_gbuf, i0, idx]);
    let p_dst = s.res(65, t_ptr_ssbo_v4, &[v_dst, i0, idx]);
    let c_p = s.res(61, t_v4, &[p_cp]);
    let g_p = s.res(61, t_v4, &[p_gp]);

    let cp_rgb = s.res(79, t_v3, &[c_p, c_p, 0, 1, 2]);
    let cp_a = s.res(81, t_f32, &[c_p, 3]);
    let gp_n = s.res(79, t_v3, &[g_p, g_p, 0, 1, 2]);
    let gp_d = s.res(81, t_f32, &[g_p, 3]);

    // Skip sky/miss pixels
    let far = s.res(190, t_bool, &[gp_d, f99]); // FOrdGreaterThanEqual
    let n2 = s.res(148, t_f32, &[gp_n, gp_n]);
    let bad_n = s.res(184, t_bool, &[n2, f_001]);
    let is_sky = s.res(166, t_bool, &[far, bad_n]);
    let l_sky = s.id();
    let l_filt = s.id();
    s.op(247, &[l_filt, 0]);
    s.op(250, &[is_sky, l_sky, l_filt]);
    s.op(248, &[l_sky]);
    s.op(62, &[p_dst, c_p]);
    s.op(253, &[]);
    s.op(248, &[l_filt]);

    let w_i = s.res(124, t_i32, &[w_u]); // Bitcast u32->i32
    let h_i = s.res(124, t_i32, &[h_u]);
    let w_max = s.res(130, t_i32, &[w_i, i1]); // ISub
    let h_max = s.res(130, t_i32, &[h_i, i1]);
    let tx_i = s.res(124, t_i32, &[tx]);
    let ty_i = s.res(124, t_i32, &[ty]);

    s.op(62, &[v_sum, v3_zero]);
    s.op(62, &[v_wsum, f0]);
    s.op(62, &[v_dy, i_m2]);

    // Outer loop: dy = -2..=2
    let ly_hdr = s.id();
    let ly_body = s.id();
    let ly_cont = s.id();
    let ly_mrg = s.id();
    s.op(249, &[ly_hdr]);
    s.op(248, &[ly_hdr]);
    let dy = s.res(61, t_i32, &[v_dy]);
    let y_ok = s.res(179, t_bool, &[dy, i2]); // SLessThanEqual
    s.op(246, &[ly_mrg, ly_cont, 0]);
    s.op(250, &[y_ok, ly_body, ly_mrg]);

    s.op(248, &[ly_body]);
    let dys = s.res(132, t_i32, &[dy, step_i]);
    let ny0 = s.res(128, t_i32, &[ty_i, dys]);
    let ny = s.glsl(glsl, t_i32, 45, &[ny0, i0, h_max]); // SClamp
    let ny_u = s.res(124, t_u32, &[ny]);
    let ny_row = s.res(132, t_u32, &[ny_u, w_u]);
    let ady = s.glsl(glsl, t_i32, 5, &[dy]); // SAbs
    let dy_eq0 = s.res(170, t_bool, &[ady, i0]);
    let dy_eq1 = s.res(170, t_bool, &[ady, i1]);
    let ky1 = s.res(169, t_f32, &[dy_eq1, f_k1, f_k2]);
    let ky = s.res(169, t_f32, &[dy_eq0, f1, ky1]);

    s.op(62, &[v_dx, i_m2]);
    let lx_hdr = s.id();
    let lx_body = s.id();
    let lx_cont = s.id();
    let lx_mrg = s.id();
    s.op(249, &[lx_hdr]);
    s.op(248, &[lx_hdr]);
    let dx = s.res(61, t_i32, &[v_dx]);
    let x_ok = s.res(179, t_bool, &[dx, i2]);
    s.op(246, &[lx_mrg, lx_cont, 0]);
    s.op(250, &[x_ok, lx_body, lx_mrg]);

    s.op(248, &[lx_body]);
    let dxs = s.res(132, t_i32, &[dx, step_i]);
    let nx0 = s.res(128, t_i32, &[tx_i, dxs]);
    let nx = s.glsl(glsl, t_i32, 45, &[nx0, i0, w_max]);
    let nx_u = s.res(124, t_u32, &[nx]);
    let nidx = s.res(128, t_u32, &[ny_row, nx_u]);

    let adx = s.glsl(glsl, t_i32, 5, &[dx]);
    let dx_eq0 = s.res(170, t_bool, &[adx, i0]);
    let dx_eq1 = s.res(170, t_bool, &[adx, i1]);
    let kx1 = s.res(169, t_f32, &[dx_eq1, f_k1, f_k2]);
    let kx = s.res(169, t_f32, &[dx_eq0, f1, kx1]);

    let p_cq = s.res(65, t_ptr_ssbo_v4, &[v_src, i0, nidx]);
    let p_gq = s.res(65, t_ptr_ssbo_v4, &[v_gbuf, i0, nidx]);
    let c_q4 = s.res(61, t_v4, &[p_cq]);
    let g_q = s.res(61, t_v4, &[p_gq]);
    let c_q = s.res(79, t_v3, &[c_q4, c_q4, 0, 1, 2]);
    let gq_n = s.res(79, t_v3, &[g_q, g_q, 0, 1, 2]);
    let gq_d = s.res(81, t_f32, &[g_q, 3]);

    let dc = s.res(131, t_v3, &[cp_rgb, c_q]);
    let dcol = s.res(148, t_f32, &[dc, dc]);
    let ndcol = s.res(127, t_f32, &[dcol]);
    let ecol = s.res(136, t_f32, &[ndcol, sig_c]);
    let w_col = s.glsl(glsl, t_f32, 27, &[ecol]); // Exp

    let nd0 = s.res(148, t_f32, &[gp_n, gq_n]);
    let nd = s.glsl(glsl, t_f32, 43, &[nd0, f0, f1]);
    let w_norm = s.glsl(glsl, t_f32, 26, &[nd, sig_n]); // Pow

    let dd0 = s.res(131, t_f32, &[gp_d, gq_d]);
    let dd = s.glsl(glsl, t_f32, 4, &[dd0]); // FAbs
    let ndd = s.res(127, t_f32, &[dd]);
    let edep = s.res(136, t_f32, &[ndd, sig_d]);
    let w_dep = s.glsl(glsl, t_f32, 27, &[edep]); // Exp

    let wk = s.res(133, t_f32, &[kx, ky]);
    let w1 = s.res(133, t_f32, &[wk, w_col]);
    let w2 = s.res(133, t_f32, &[w1, w_norm]);
    let w = s.res(133, t_f32, &[w2, w_dep]);

    let cw = s.res(142, t_v3, &[c_q, w]);
    let osum = s.res(61, t_v3, &[v_sum]);
    let nsum = s.res(129, t_v3, &[osum, cw]);
    s.op(62, &[v_sum, nsum]);
    let ow = s.res(61, t_f32, &[v_wsum]);
    let nw = s.res(129, t_f32, &[ow, w]);
    s.op(62, &[v_wsum, nw]);
    s.op(249, &[lx_cont]);

    s.op(248, &[lx_cont]);
    let ndx = s.res(128, t_i32, &[dx, i1]);
    s.op(62, &[v_dx, ndx]);
    s.op(249, &[lx_hdr]);

    s.op(248, &[lx_mrg]);
    s.op(249, &[ly_cont]);

    s.op(248, &[ly_cont]);
    let ndy = s.res(128, t_i32, &[dy, i1]);
    s.op(62, &[v_dy, ndy]);
    s.op(249, &[ly_hdr]);

    s.op(248, &[ly_mrg]);
    let fsum = s.res(61, t_v3, &[v_sum]);
    let fwsum = s.res(61, t_f32, &[v_wsum]);
    let has_w = s.res(186, t_bool, &[fwsum, f_1e6]);
    let inv0 = s.res(136, t_f32, &[f1, fwsum]);
    let inv = s.res(169, t_f32, &[has_w, inv0, f1]);
    let out3 = s.res(142, t_v3, &[fsum, inv]);
    let ox = s.res(81, t_f32, &[out3, 0]);
    let oy = s.res(81, t_f32, &[out3, 1]);
    let oz = s.res(81, t_f32, &[out3, 2]);
    let out4 = s.res(80, t_v4, &[ox, oy, oz, cp_a]);
    s.op(62, &[p_dst, out4]);
    s.op(253, &[]);
    s.op(56, &[]);

    s.finish()
}
