//! Self-contained SPIR-V 1.3 Vertex + Fragment PBR shader emitter for `xuma-backend-vulkan`.
//!
//! Matches `PBR_HLSL` in `xuma-backend-d3d12/src/raster3d.rs` formula-for-formula
//! (column-major MVP/Model, TBN normal map, metallic-roughness Fresnel + Blinn-Phong specular,
//! mipmapped albedo + normal map sampling, alpha output) with zero external shader compiler.

struct Spv {
    next: u32,
    header: Vec<u32>,
    decos: Vec<u32>,
    types: Vec<u32>,
    body: Vec<u32>,
}

impl Spv {
    fn new() -> Self {
        Self {
            next: 1,
            header: Vec::new(),
            decos: Vec::new(),
            types: Vec::new(),
            body: Vec::new(),
        }
    }

    fn id(&mut self) -> u32 {
        let i = self.next;
        self.next += 1;
        i
    }

    fn push(buf: &mut Vec<u32>, opcode: u16, ops: &[u32]) {
        buf.push((((1 + ops.len()) as u32) << 16) | (opcode as u32));
        buf.extend_from_slice(ops);
    }

    fn finish(self) -> Vec<u32> {
        let mut out = Vec::with_capacity(5 + self.header.len() + self.decos.len() + self.types.len() + self.body.len());
        out.extend_from_slice(&[0x0723_0203, 0x0001_0300, 0, self.next, 0]);
        out.extend_from_slice(&self.header);
        out.extend_from_slice(&self.decos);
        out.extend_from_slice(&self.types);
        out.extend_from_slice(&self.body);
        out
    }
}

fn pack_str(s: &str) -> Vec<u32> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// Emits SPIR-V 1.3 Vertex Shader matching `PBR_HLSL::VSMain`.
pub fn emit_pbr_vs_spirv() -> Vec<u32> {
    let mut s = Spv::new();

    let glsl = s.id();
    let main_fn = s.id();

    // Header
    Spv::push(&mut s.header, 17, &[1]); // OpCapability Shader
    let mut ext_ops = vec![glsl];
    ext_ops.extend(pack_str("GLSL.std.450"));
    Spv::push(&mut s.header, 11, &ext_ops); // OpExtInstImport
    Spv::push(&mut s.header, 14, &[0, 1]); // OpMemoryModel Logical GLSL450

    // Types
    let t_void = s.id();
    let t_fn = s.id();
    let t_f32 = s.id();
    let t_i32 = s.id();
    let t_v2 = s.id();
    let t_v3 = s.id();
    let t_v4 = s.id();
    let t_m4 = s.id();
    let t_in_v2 = s.id();
    let t_in_v3 = s.id();
    let t_in_v4 = s.id();
    let t_out_v2 = s.id();
    let t_out_v3 = s.id();
    let t_out_v4 = s.id();
    let t_ubo_struct = s.id();
    let t_ptr_ubo = s.id();
    let t_ptr_ubo_m4 = s.id();

    Spv::push(&mut s.types, 19, &[t_void]);
    Spv::push(&mut s.types, 33, &[t_fn, t_void]);
    Spv::push(&mut s.types, 22, &[t_f32, 32]);
    Spv::push(&mut s.types, 21, &[t_i32, 32, 1]);
    Spv::push(&mut s.types, 23, &[t_v2, t_f32, 2]);
    Spv::push(&mut s.types, 23, &[t_v3, t_f32, 3]);
    Spv::push(&mut s.types, 23, &[t_v4, t_f32, 4]);
    Spv::push(&mut s.types, 24, &[t_m4, t_v4, 4]); // OpTypeMatrix
    Spv::push(&mut s.types, 32, &[t_in_v2, 1, t_v2]);
    Spv::push(&mut s.types, 32, &[t_in_v3, 1, t_v3]);
    Spv::push(&mut s.types, 32, &[t_in_v4, 1, t_v4]);
    Spv::push(&mut s.types, 32, &[t_out_v2, 3, t_v2]);
    Spv::push(&mut s.types, 32, &[t_out_v3, 3, t_v3]);
    Spv::push(&mut s.types, 32, &[t_out_v4, 3, t_v4]);
    // UBO struct: mvp(0), model(64), cam_pos(128), light_dir(144), base_color(160), pbr_params(176)
    Spv::push(&mut s.types, 30, &[t_ubo_struct, t_m4, t_m4, t_v4, t_v4, t_v4, t_v4]);
    Spv::push(&mut s.types, 32, &[t_ptr_ubo, 2, t_ubo_struct]); // Uniform = 2
    Spv::push(&mut s.types, 32, &[t_ptr_ubo_m4, 2, t_m4]);

    let c0 = s.id();
    let c1 = s.id();
    let f0 = s.id();
    let f1 = s.id();
    Spv::push(&mut s.types, 43, &[t_i32, c0, 0]);
    Spv::push(&mut s.types, 43, &[t_i32, c1, 1]);
    Spv::push(&mut s.types, 43, &[t_f32, f0, 0.0f32.to_bits()]);
    Spv::push(&mut s.types, 43, &[t_f32, f1, 1.0f32.to_bits()]);

    // Interface variables
    let in_pos = s.id();
    let in_nrm = s.id();
    let in_uv = s.id();
    let in_tan = s.id();
    let out_gl_pos = s.id();
    let out_wpos = s.id();
    let out_wnrm = s.id();
    let out_uv = s.id();
    let out_wtan = s.id();
    let ubo = s.id();

    Spv::push(&mut s.types, 59, &[t_in_v3, in_pos, 1]);
    Spv::push(&mut s.types, 59, &[t_in_v3, in_nrm, 1]);
    Spv::push(&mut s.types, 59, &[t_in_v2, in_uv, 1]);
    Spv::push(&mut s.types, 59, &[t_in_v4, in_tan, 1]);
    Spv::push(&mut s.types, 59, &[t_out_v4, out_gl_pos, 3]);
    Spv::push(&mut s.types, 59, &[t_out_v3, out_wpos, 3]);
    Spv::push(&mut s.types, 59, &[t_out_v3, out_wnrm, 3]);
    Spv::push(&mut s.types, 59, &[t_out_v2, out_uv, 3]);
    Spv::push(&mut s.types, 59, &[t_out_v3, out_wtan, 3]);
    Spv::push(&mut s.types, 59, &[t_ptr_ubo, ubo, 2]);

    // Entry point (Vertex = 0)
    let mut ep = vec![0, main_fn];
    ep.extend(pack_str("main"));
    ep.extend_from_slice(&[in_pos, in_nrm, in_uv, in_tan, out_gl_pos, out_wpos, out_wnrm, out_uv, out_wtan]);
    Spv::push(&mut s.header, 15, &ep);

    // Decorations
    Spv::push(&mut s.decos, 71, &[in_pos, 30, 0]);
    Spv::push(&mut s.decos, 71, &[in_nrm, 30, 1]);
    Spv::push(&mut s.decos, 71, &[in_uv, 30, 2]);
    Spv::push(&mut s.decos, 71, &[in_tan, 30, 3]);
    Spv::push(&mut s.decos, 71, &[out_gl_pos, 11, 0]); // BuiltIn Position
    Spv::push(&mut s.decos, 71, &[out_wpos, 30, 0]);
    Spv::push(&mut s.decos, 71, &[out_wnrm, 30, 1]);
    Spv::push(&mut s.decos, 71, &[out_uv, 30, 2]);
    Spv::push(&mut s.decos, 71, &[out_wtan, 30, 3]);
    Spv::push(&mut s.decos, 71, &[t_ubo_struct, 2]); // Block
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 0, 35, 0]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 0, 5]); // ColMajor
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 0, 7, 16]); // MatrixStride 16
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 1, 35, 64]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 1, 5]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 1, 7, 16]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 2, 35, 128]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 3, 35, 144]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 4, 35, 160]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 5, 35, 176]);
    Spv::push(&mut s.decos, 71, &[ubo, 34, 0]); // DescriptorSet 0
    Spv::push(&mut s.decos, 71, &[ubo, 33, 0]); // Binding 0

    // Function body
    let lbl = s.id();
    Spv::push(&mut s.body, 54, &[t_void, main_fn, 0, t_fn]);
    Spv::push(&mut s.body, 248, &[lbl]);

    let p_mvp = s.id();
    let mvp = s.id();
    let p_mdl = s.id();
    let mdl = s.id();
    Spv::push(&mut s.body, 65, &[t_ptr_ubo_m4, p_mvp, ubo, c0]);
    Spv::push(&mut s.body, 61, &[t_m4, mvp, p_mvp]);
    Spv::push(&mut s.body, 65, &[t_ptr_ubo_m4, p_mdl, ubo, c1]);
    Spv::push(&mut s.body, 61, &[t_m4, mdl, p_mdl]);

    let pos = s.id();
    let nrm = s.id();
    let uv = s.id();
    let tan = s.id();
    Spv::push(&mut s.body, 61, &[t_v3, pos, in_pos]);
    Spv::push(&mut s.body, 61, &[t_v3, nrm, in_nrm]);
    Spv::push(&mut s.body, 61, &[t_v2, uv, in_uv]);
    Spv::push(&mut s.body, 61, &[t_v4, tan, in_tan]);

    let pos4 = s.id();
    let clip = s.id();
    let wpos4 = s.id();
    let wpos3 = s.id();
    Spv::push(&mut s.body, 80, &[t_v4, pos4, pos, f1]); // OpCompositeConstruct
    Spv::push(&mut s.body, 145, &[t_v4, clip, mvp, pos4]); // OpMatrixTimesVector
    Spv::push(&mut s.body, 62, &[out_gl_pos, clip]);
    Spv::push(&mut s.body, 145, &[t_v4, wpos4, mdl, pos4]);
    Spv::push(&mut s.body, 79, &[t_v3, wpos3, wpos4, wpos4, 0, 1, 2]); // OpVectorShuffle
    Spv::push(&mut s.body, 62, &[out_wpos, wpos3]);

    // world_normal = normalize((model * vec4(nrm, 0.0)).xyz)
    let nrm4 = s.id();
    let wn4 = s.id();
    let wn3 = s.id();
    let wn_norm = s.id();
    Spv::push(&mut s.body, 80, &[t_v4, nrm4, nrm, f0]);
    Spv::push(&mut s.body, 145, &[t_v4, wn4, mdl, nrm4]);
    Spv::push(&mut s.body, 79, &[t_v3, wn3, wn4, wn4, 0, 1, 2]);
    Spv::push(&mut s.body, 12, &[t_v3, wn_norm, glsl, 69, wn3]); // Normalize(69)
    Spv::push(&mut s.body, 62, &[out_wnrm, wn_norm]);

    // world_tangent = normalize((model * vec4(tan.xyz, 0.0)).xyz)
    let tan3 = s.id();
    let tan4 = s.id();
    let wt4 = s.id();
    let wt3 = s.id();
    let wt_norm = s.id();
    Spv::push(&mut s.body, 79, &[t_v3, tan3, tan, tan, 0, 1, 2]);
    Spv::push(&mut s.body, 80, &[t_v4, tan4, tan3, f0]);
    Spv::push(&mut s.body, 145, &[t_v4, wt4, mdl, tan4]);
    Spv::push(&mut s.body, 79, &[t_v3, wt3, wt4, wt4, 0, 1, 2]);
    Spv::push(&mut s.body, 12, &[t_v3, wt_norm, glsl, 69, wt3]);
    Spv::push(&mut s.body, 62, &[out_wtan, wt_norm]);

    Spv::push(&mut s.body, 62, &[out_uv, uv]);
    Spv::push(&mut s.body, 253, &[]);
    Spv::push(&mut s.body, 56, &[]);
    s.finish()
}

/// Emits SPIR-V 1.3 Fragment Shader matching `PBR_HLSL::PSMain` formula-for-formula.
pub fn emit_pbr_fs_spirv() -> Vec<u32> {
    let mut s = Spv::new();

    let glsl = s.id();
    let main_fn = s.id();

    Spv::push(&mut s.header, 17, &[1]); // OpCapability Shader
    let mut ext_ops = vec![glsl];
    ext_ops.extend(pack_str("GLSL.std.450"));
    Spv::push(&mut s.header, 11, &ext_ops);
    Spv::push(&mut s.header, 14, &[0, 1]);

    // Types
    let t_void = s.id();
    let t_fn = s.id();
    let t_f32 = s.id();
    let t_i32 = s.id();
    let t_bool = s.id();
    let t_v2 = s.id();
    let t_v3 = s.id();
    let t_v4 = s.id();
    let t_m4 = s.id();
    let t_in_v2 = s.id();
    let t_in_v3 = s.id();
    let t_out_v4 = s.id();
    let t_img2d = s.id();
    let t_samp_img = s.id();
    let t_ptr_samp = s.id();
    let t_ubo_struct = s.id();
    let t_ptr_ubo = s.id();
    let t_ptr_ubo_v4 = s.id();

    Spv::push(&mut s.types, 19, &[t_void]);
    Spv::push(&mut s.types, 33, &[t_fn, t_void]);
    Spv::push(&mut s.types, 22, &[t_f32, 32]);
    Spv::push(&mut s.types, 21, &[t_i32, 32, 1]);
    Spv::push(&mut s.types, 20, &[t_bool]);
    Spv::push(&mut s.types, 23, &[t_v2, t_f32, 2]);
    Spv::push(&mut s.types, 23, &[t_v3, t_f32, 3]);
    Spv::push(&mut s.types, 23, &[t_v4, t_f32, 4]);
    Spv::push(&mut s.types, 24, &[t_m4, t_v4, 4]);
    Spv::push(&mut s.types, 32, &[t_in_v2, 1, t_v2]);
    Spv::push(&mut s.types, 32, &[t_in_v3, 1, t_v3]);
    Spv::push(&mut s.types, 32, &[t_out_v4, 3, t_v4]);
    // OpTypeImage: SampledType=f32, Dim=2D(1), Depth=0, Arrayed=0, MS=0, Sampled=1, Format=Unknown(0)
    Spv::push(&mut s.types, 25, &[t_img2d, t_f32, 1, 0, 0, 0, 1, 0]);
    Spv::push(&mut s.types, 27, &[t_samp_img, t_img2d]); // OpTypeSampledImage
    Spv::push(&mut s.types, 32, &[t_ptr_samp, 0, t_samp_img]); // UniformConstant = 0
    Spv::push(&mut s.types, 30, &[t_ubo_struct, t_m4, t_m4, t_v4, t_v4, t_v4, t_v4]);
    Spv::push(&mut s.types, 32, &[t_ptr_ubo, 2, t_ubo_struct]);
    Spv::push(&mut s.types, 32, &[t_ptr_ubo_v4, 2, t_v4]);

    let (c2, c3, c4, c5) = {
        let mut const_i = |v: u32| -> u32 {
            let id = s.id();
            Spv::push(&mut s.types, 43, &[t_i32, id, v]);
            id
        };
        (const_i(2), const_i(3), const_i(4), const_i(5))
    };
    let mut const_f = |v: f32| -> u32 {
        let id = s.id();
        Spv::push(&mut s.types, 43, &[t_f32, id, v.to_bits()]);
        id
    };
    let f0 = const_f(0.0);
    let f_004 = const_f(0.04);
    let f_008 = const_f(0.08);
    let f_01 = const_f(0.1);
    let f_016 = const_f(0.16);
    let f_019 = const_f(0.19);
    let f_024 = const_f(0.24);
    let f_05 = const_f(0.5);
    let f_08 = const_f(0.8);
    let f_085 = const_f(0.85);
    let f1 = const_f(1.0);
    let f_14 = const_f(1.4);
    let f2 = const_f(2.0);
    let f5 = const_f(5.0);
    let f8 = const_f(8.0);
    let f96 = const_f(96.0);

    let v3_zero = s.id();
    let v3_one = s.id();
    let v3_f04 = s.id();
    let v3_amb = s.id();
    Spv::push(&mut s.types, 44, &[t_v3, v3_zero, f0, f0, f0]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_one, f1, f1, f1]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_f04, f_004, f_004, f_004]);
    Spv::push(&mut s.types, 44, &[t_v3, v3_amb, f_016, f_019, f_024]);

    // Globals
    let in_wpos = s.id();
    let in_wnrm = s.id();
    let in_uv = s.id();
    let in_wtan = s.id();
    let out_col = s.id();
    let ubo = s.id();
    let tex_albedo = s.id();
    let tex_normal = s.id();

    Spv::push(&mut s.types, 59, &[t_in_v3, in_wpos, 1]);
    Spv::push(&mut s.types, 59, &[t_in_v3, in_wnrm, 1]);
    Spv::push(&mut s.types, 59, &[t_in_v2, in_uv, 1]);
    Spv::push(&mut s.types, 59, &[t_in_v3, in_wtan, 1]);
    Spv::push(&mut s.types, 59, &[t_out_v4, out_col, 3]);
    Spv::push(&mut s.types, 59, &[t_ptr_ubo, ubo, 2]);
    Spv::push(&mut s.types, 59, &[t_ptr_samp, tex_albedo, 0]);
    Spv::push(&mut s.types, 59, &[t_ptr_samp, tex_normal, 0]);

    // Entry point (Fragment = 4) + OriginUpperLeft (7)
    let mut ep = vec![4, main_fn];
    ep.extend(pack_str("main"));
    ep.extend_from_slice(&[in_wpos, in_wnrm, in_uv, in_wtan, out_col]);
    Spv::push(&mut s.header, 15, &ep);
    Spv::push(&mut s.header, 16, &[main_fn, 7]);

    // Decorations
    Spv::push(&mut s.decos, 71, &[in_wpos, 30, 0]);
    Spv::push(&mut s.decos, 71, &[in_wnrm, 30, 1]);
    Spv::push(&mut s.decos, 71, &[in_uv, 30, 2]);
    Spv::push(&mut s.decos, 71, &[in_wtan, 30, 3]);
    Spv::push(&mut s.decos, 71, &[out_col, 30, 0]);
    Spv::push(&mut s.decos, 71, &[t_ubo_struct, 2]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 0, 35, 0]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 0, 5]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 0, 7, 16]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 1, 35, 64]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 1, 5]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 1, 7, 16]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 2, 35, 128]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 3, 35, 144]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 4, 35, 160]);
    Spv::push(&mut s.decos, 72, &[t_ubo_struct, 5, 35, 176]);
    Spv::push(&mut s.decos, 71, &[ubo, 34, 0]);
    Spv::push(&mut s.decos, 71, &[ubo, 33, 0]);
    Spv::push(&mut s.decos, 71, &[tex_albedo, 34, 0]);
    Spv::push(&mut s.decos, 71, &[tex_albedo, 33, 1]);
    Spv::push(&mut s.decos, 71, &[tex_normal, 34, 0]);
    Spv::push(&mut s.decos, 71, &[tex_normal, 33, 2]);

    // Function body
    let lbl = s.id();
    Spv::push(&mut s.body, 54, &[t_void, main_fn, 0, t_fn]);
    Spv::push(&mut s.body, 248, &[lbl]);

    let wpos = s.id();
    let wnrm = s.id();
    let uv = s.id();
    let wtan = s.id();
    Spv::push(&mut s.body, 61, &[t_v3, wpos, in_wpos]);
    Spv::push(&mut s.body, 61, &[t_v3, wnrm, in_wnrm]);
    Spv::push(&mut s.body, 61, &[t_v2, uv, in_uv]);
    Spv::push(&mut s.body, 61, &[t_v3, wtan, in_wtan]);

    // Load UBO fields
    let load_ubo = |s: &mut Spv, idx_id: u32| -> u32 {
        let p = s.id();
        let v = s.id();
        Spv::push(&mut s.body, 65, &[t_ptr_ubo_v4, p, ubo, idx_id]);
        Spv::push(&mut s.body, 61, &[t_v4, v, p]);
        v
    };
    let cam4 = load_ubo(&mut s, c2);
    let ldir4 = load_ubo(&mut s, c3);
    let bcol4 = load_ubo(&mut s, c4);
    let pbr4 = load_ubo(&mut s, c5);

    // Sample albedo_tex & normal_tex
    let sa = s.id();
    let a4 = s.id();
    let a3 = s.id();
    let bc3 = s.id();
    let albedo = s.id();
    Spv::push(&mut s.body, 61, &[t_samp_img, sa, tex_albedo]);
    Spv::push(&mut s.body, 87, &[t_v4, a4, sa, uv]); // OpImageSampleImplicitLod
    Spv::push(&mut s.body, 79, &[t_v3, a3, a4, a4, 0, 1, 2]);
    Spv::push(&mut s.body, 79, &[t_v3, bc3, bcol4, bcol4, 0, 1, 2]);
    Spv::push(&mut s.body, 133, &[t_v3, albedo, a3, bc3]); // OpFMul

    let sn = s.id();
    let nm4 = s.id();
    let nm3 = s.id();
    let nm_2 = s.id();
    let nm_ts = s.id();
    Spv::push(&mut s.body, 61, &[t_samp_img, sn, tex_normal]);
    Spv::push(&mut s.body, 87, &[t_v4, nm4, sn, uv]);
    Spv::push(&mut s.body, 79, &[t_v3, nm3, nm4, nm4, 0, 1, 2]);
    Spv::push(&mut s.body, 142, &[t_v3, nm_2, nm3, f2]); // OpVectorTimesScalar
    Spv::push(&mut s.body, 131, &[t_v3, nm_ts, nm_2, v3_one]); // OpFSub

    // Base N & TBN perturbed N_nm
    let n_base = s.id();
    Spv::push(&mut s.body, 12, &[t_v3, n_base, glsl, 69, wnrm]);
    let t_dot_n = s.id();
    let n_proj = s.id();
    let t_orth = s.id();
    let t_vec = s.id();
    let b_vec = s.id();
    Spv::push(&mut s.body, 148, &[t_f32, t_dot_n, wtan, n_base]); // OpDot
    Spv::push(&mut s.body, 142, &[t_v3, n_proj, n_base, t_dot_n]);
    Spv::push(&mut s.body, 131, &[t_v3, t_orth, wtan, n_proj]);
    Spv::push(&mut s.body, 12, &[t_v3, t_vec, glsl, 69, t_orth]);
    Spv::push(&mut s.body, 12, &[t_v3, b_vec, glsl, 68, n_base, t_vec]); // Cross(68)

    let nmx = s.id();
    let nmy = s.id();
    let nmz_raw = s.id();
    let nmz = s.id();
    Spv::push(&mut s.body, 81, &[t_f32, nmx, nm_ts, 0]); // OpCompositeExtract
    Spv::push(&mut s.body, 81, &[t_f32, nmy, nm_ts, 1]);
    Spv::push(&mut s.body, 81, &[t_f32, nmz_raw, nm_ts, 2]);
    Spv::push(&mut s.body, 12, &[t_f32, nmz, glsl, 40, nmz_raw, f_01]); // FMax(40)

    let tx = s.id();
    let by = s.id();
    let nz = s.id();
    let tb = s.id();
    let tbn = s.id();
    let n_pert = s.id();
    Spv::push(&mut s.body, 142, &[t_v3, tx, t_vec, nmx]);
    Spv::push(&mut s.body, 142, &[t_v3, by, b_vec, nmy]);
    Spv::push(&mut s.body, 142, &[t_v3, nz, n_base, nmz]);
    Spv::push(&mut s.body, 129, &[t_v3, tb, tx, by]); // OpFAdd
    Spv::push(&mut s.body, 129, &[t_v3, tbn, tb, nz]);
    Spv::push(&mut s.body, 12, &[t_v3, n_pert, glsl, 69, tbn]);

    // Select N = (pbr_params.w > 0.5) ? n_pert : n_base
    let use_nm_f = s.id();
    let use_nm_b = s.id();
    let n_final = s.id();
    Spv::push(&mut s.body, 81, &[t_f32, use_nm_f, pbr4, 3]);
    Spv::push(&mut s.body, 186, &[t_bool, use_nm_b, use_nm_f, f_05]); // OpFOrdGreaterThan
    Spv::push(&mut s.body, 169, &[t_v3, n_final, use_nm_b, n_pert, n_base]); // OpSelect

    // L, V, H
    let l3 = s.id();
    let l_vec = s.id();
    let cam3 = s.id();
    let v_raw = s.id();
    let v_vec = s.id();
    let lh_raw = s.id();
    let h_vec = s.id();
    Spv::push(&mut s.body, 79, &[t_v3, l3, ldir4, ldir4, 0, 1, 2]);
    Spv::push(&mut s.body, 12, &[t_v3, l_vec, glsl, 69, l3]);
    Spv::push(&mut s.body, 79, &[t_v3, cam3, cam4, cam4, 0, 1, 2]);
    Spv::push(&mut s.body, 131, &[t_v3, v_raw, cam3, wpos]);
    Spv::push(&mut s.body, 12, &[t_v3, v_vec, glsl, 69, v_raw]);
    Spv::push(&mut s.body, 129, &[t_v3, lh_raw, l_vec, v_vec]);
    Spv::push(&mut s.body, 12, &[t_v3, h_vec, glsl, 69, lh_raw]);

    let ndl_r = s.id();
    let ndl = s.id();
    let ndh_r = s.id();
    let ndh = s.id();
    let ndv_r = s.id();
    let ndv = s.id();
    Spv::push(&mut s.body, 148, &[t_f32, ndl_r, n_final, l_vec]);
    Spv::push(&mut s.body, 12, &[t_f32, ndl, glsl, 40, ndl_r, f0]);
    Spv::push(&mut s.body, 148, &[t_f32, ndh_r, n_final, h_vec]);
    Spv::push(&mut s.body, 12, &[t_f32, ndh, glsl, 40, ndh_r, f0]);
    Spv::push(&mut s.body, 148, &[t_f32, ndv_r, n_final, v_vec]);
    Spv::push(&mut s.body, 12, &[t_f32, ndv, glsl, 40, ndv_r, f0]);

    let metallic = s.id();
    let rough_raw = s.id();
    let alpha = s.id();
    let rough = s.id();
    let shininess = s.id();
    Spv::push(&mut s.body, 81, &[t_f32, metallic, pbr4, 0]);
    Spv::push(&mut s.body, 81, &[t_f32, rough_raw, pbr4, 1]);
    Spv::push(&mut s.body, 81, &[t_f32, alpha, pbr4, 2]);
    Spv::push(&mut s.body, 12, &[t_f32, rough, glsl, 43, rough_raw, f_008, f1]); // FClamp(43)
    Spv::push(&mut s.body, 12, &[t_f32, shininess, glsl, 46, f96, f8, rough]); // FMix(46)

    // F0 = mix(vec3(0.04), albedo, vec3(metallic))
    let met3 = s.id();
    let f0_vec = s.id();
    Spv::push(&mut s.body, 80, &[t_v3, met3, metallic, metallic, metallic]);
    Spv::push(&mut s.body, 12, &[t_v3, f0_vec, glsl, 46, v3_f04, albedo, met3]);

    // fresnel = pow(1 - ndotv, 5)
    let one_m_ndv = s.id();
    let fres = s.id();
    let one_m_f0 = s.id();
    let fres_term = s.id();
    let f_vec = s.id();
    Spv::push(&mut s.body, 131, &[t_f32, one_m_ndv, f1, ndv]);
    Spv::push(&mut s.body, 12, &[t_f32, fres, glsl, 26, one_m_ndv, f5]); // Pow(26)
    Spv::push(&mut s.body, 131, &[t_v3, one_m_f0, v3_one, f0_vec]);
    Spv::push(&mut s.body, 142, &[t_v3, fres_term, one_m_f0, fres]);
    Spv::push(&mut s.body, 129, &[t_v3, f_vec, f0_vec, fres_term]);

    // diffuse = albedo * ((1 - metallic) * ndotl * 0.85)
    let one_m_met = s.id();
    let diff_k1 = s.id();
    let diff_k = s.id();
    let diffuse = s.id();
    Spv::push(&mut s.body, 131, &[t_f32, one_m_met, f1, metallic]);
    Spv::push(&mut s.body, 133, &[t_f32, diff_k1, one_m_met, ndl]);
    Spv::push(&mut s.body, 133, &[t_f32, diff_k, diff_k1, f_085]);
    Spv::push(&mut s.body, 142, &[t_v3, diffuse, albedo, diff_k]);

    // spec = F * pow(ndoth, shininess) * (1.4 - rough * 0.8) * (ndotl > 0 ? 1 : 0)
    let spec_p = s.id();
    let r_08 = s.id();
    let spec_scale = s.id();
    let ndl_pos = s.id();
    let lit_mask = s.id();
    let spec_k1 = s.id();
    let spec_k = s.id();
    let spec = s.id();
    Spv::push(&mut s.body, 12, &[t_f32, spec_p, glsl, 26, ndh, shininess]);
    Spv::push(&mut s.body, 133, &[t_f32, r_08, rough, f_08]);
    Spv::push(&mut s.body, 131, &[t_f32, spec_scale, f_14, r_08]);
    Spv::push(&mut s.body, 186, &[t_bool, ndl_pos, ndl, f0]);
    Spv::push(&mut s.body, 169, &[t_f32, lit_mask, ndl_pos, f1, f0]);
    Spv::push(&mut s.body, 133, &[t_f32, spec_k1, spec_p, spec_scale]);
    Spv::push(&mut s.body, 133, &[t_f32, spec_k, spec_k1, lit_mask]);
    Spv::push(&mut s.body, 142, &[t_v3, spec, f_vec, spec_k]);

    // ambient = albedo * vec3(0.16, 0.19, 0.24)
    let ambient = s.id();
    let sum1 = s.id();
    let sum2 = s.id();
    let clamped = s.id();
    let final4 = s.id();
    Spv::push(&mut s.body, 133, &[t_v3, ambient, albedo, v3_amb]);
    Spv::push(&mut s.body, 129, &[t_v3, sum1, ambient, diffuse]);
    Spv::push(&mut s.body, 129, &[t_v3, sum2, sum1, spec]);
    Spv::push(&mut s.body, 12, &[t_v3, clamped, glsl, 43, sum2, v3_zero, v3_one]);
    Spv::push(&mut s.body, 80, &[t_v4, final4, clamped, alpha]);
    Spv::push(&mut s.body, 62, &[out_col, final4]);
    Spv::push(&mut s.body, 253, &[]);
    Spv::push(&mut s.body, 56, &[]);
    s.finish()
}
