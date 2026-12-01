//! XUMA BVH — API-independent BLAS & TLAS acceleration structures with exact ray intersection.

#[derive(Clone, Copy, Debug)]
pub struct Ray {
    pub origin: [f32; 3],
    pub dir: [f32; 3],
    pub t_min: f32,
    pub t_max: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Triangle {
    pub v0: [f32; 3],
    pub v1: [f32; 3],
    pub v2: [f32; 3],
    pub material_id: u32,
}

impl Triangle {
    pub fn aabb(&self) -> Aabb {
        let mut b = Aabb::empty();
        b.grow(self.v0);
        b.grow(self.v1);
        b.grow(self.v2);
        b
    }

    pub fn normal(&self) -> [f32; 3] {
        let e1 = sub3(self.v1, self.v0);
        let e2 = sub3(self.v2, self.v0);
        normalize3(cross3(e1, e2))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb {
    pub fn empty() -> Self {
        Self {
            min: [f32::INFINITY; 3],
            max: [f32::NEG_INFINITY; 3],
        }
    }

    pub fn grow(&mut self, p: [f32; 3]) {
        for i in 0..3 {
            self.min[i] = self.min[i].min(p[i]);
            self.max[i] = self.max[i].max(p[i]);
        }
    }

    pub fn union(&self, o: &Aabb) -> Aabb {
        Aabb {
            min: [
                self.min[0].min(o.min[0]),
                self.min[1].min(o.min[1]),
                self.min[2].min(o.min[2]),
            ],
            max: [
                self.max[0].max(o.max[0]),
                self.max[1].max(o.max[1]),
                self.max[2].max(o.max[2]),
            ],
        }
    }

    pub fn translated(&self, t: [f32; 3]) -> Aabb {
        Aabb {
            min: [self.min[0] + t[0], self.min[1] + t[1], self.min[2] + t[2]],
            max: [self.max[0] + t[0], self.max[1] + t[1], self.max[2] + t[2]],
        }
    }

    pub fn intersect(&self, r: &Ray, best_t: f32) -> bool {
        let mut tmin = r.t_min;
        let mut tmax = best_t;
        for i in 0..3 {
            let inv = if r.dir[i].abs() > 1e-12 {
                1.0 / r.dir[i]
            } else {
                1e12_f32.copysign(r.dir[i])
            };
            let mut t0 = (self.min[i] - r.origin[i]) * inv;
            let mut t1 = (self.max[i] - r.origin[i]) * inv;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            tmin = tmin.max(t0);
            tmax = tmax.min(t1);
            if tmax < tmin {
                return false;
            }
        }
        true
    }
}

#[derive(Clone, Copy, Debug)]
pub struct HitRecord {
    pub t: f32,
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub bary_u: f32,
    pub bary_v: f32,
    pub material_id: u32,
    pub instance_id: u32,
}

/// Bottom-Level Acceleration Structure (geometry triangles + bounding box).
pub struct Blas {
    pub id: u64,
    pub triangles: Vec<Triangle>,
    pub bounds: Aabb,
}

impl Blas {
    pub fn build(id: u64, triangles: Vec<Triangle>) -> Self {
        let mut bounds = Aabb::empty();
        for t in &triangles {
            bounds = bounds.union(&t.aabb());
        }
        Self {
            id,
            triangles,
            bounds,
        }
    }

    pub fn estimated_bytes(&self) -> u64 {
        (self.triangles.len() as u64) * 64 + 256
    }

    pub fn intersect(&self, ray: &Ray, best_t: f32, instance_id: u32) -> Option<HitRecord> {
        if !self.bounds.intersect(ray, best_t) {
            return None;
        }
        let mut closest_t = best_t;
        let mut best: Option<HitRecord> = None;

        for tri in &self.triangles {
            if let Some((t, u, v)) = moller_trumbore(ray, tri)
                && t < closest_t
            {
                closest_t = t;
                best = Some(HitRecord {
                    t,
                    position: [
                        ray.origin[0] + ray.dir[0] * t,
                        ray.origin[1] + ray.dir[1] * t,
                        ray.origin[2] + ray.dir[2] * t,
                    ],
                    normal: tri.normal(),
                    bary_u: u,
                    bary_v: v,
                    material_id: tri.material_id,
                    instance_id,
                });
            }
        }
        best
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TlasInstance {
    pub instance_id: u32,
    pub blas_id: u64,
    pub translation: [f32; 3],
    pub mask: u8,
}

/// Top-Level Acceleration Structure over BLAS instances.
#[derive(Default)]
pub struct Tlas {
    pub instances: Vec<TlasInstance>,
    pub instance_bounds: Vec<Aabb>,
    pub root_bounds: Option<Aabb>,
}

impl Tlas {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_instance(&mut self, inst: TlasInstance) {
        self.instances.push(inst);
    }

    pub fn update_translation(&mut self, idx: usize, translation: [f32; 3]) {
        if let Some(inst) = self.instances.get_mut(idx) {
            inst.translation = translation;
        }
    }

    pub fn rebuild(&mut self, blases: &[&Blas]) {
        self.instance_bounds.clear();
        let mut root = Aabb::empty();
        for inst in &self.instances {
            let b = blases
                .iter()
                .find(|b| b.id == inst.blas_id)
                .map(|b| b.bounds.translated(inst.translation))
                .unwrap_or_else(Aabb::empty);
            root = root.union(&b);
            self.instance_bounds.push(b);
        }
        self.root_bounds = if self.instances.is_empty() {
            None
        } else {
            Some(root)
        };
    }

    pub fn trace(&self, ray: &Ray, blases: &[&Blas]) -> Option<HitRecord> {
        let root = self.root_bounds?;
        if !root.intersect(ray, ray.t_max) {
            return None;
        }
        let mut best_t = ray.t_max;
        let mut best: Option<HitRecord> = None;

        for (i, inst) in self.instances.iter().enumerate() {
            if !self.instance_bounds[i].intersect(ray, best_t) {
                continue;
            }
            let Some(blas) = blases.iter().find(|b| b.id == inst.blas_id) else {
                continue;
            };
            let local_ray = Ray {
                origin: sub3(ray.origin, inst.translation),
                dir: ray.dir,
                t_min: ray.t_min,
                t_max: best_t,
            };
            if let Some(mut hit) = blas.intersect(&local_ray, best_t, inst.instance_id) {
                best_t = hit.t;
                hit.position = add3(hit.position, inst.translation);
                best = Some(hit);
            }
        }
        best
    }
}

fn moller_trumbore(ray: &Ray, tri: &Triangle) -> Option<(f32, f32, f32)> {
    let e1 = sub3(tri.v1, tri.v0);
    let e2 = sub3(tri.v2, tri.v0);
    let p = cross3(ray.dir, e2);
    let det = dot3(e1, p);
    if det.abs() < 1e-8 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = sub3(ray.origin, tri.v0);
    let u = dot3(tvec, p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross3(tvec, e1);
    let v = dot3(ray.dir, q) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = dot3(e2, q) * inv_det;
    if t >= ray.t_min && t <= ray.t_max {
        Some((t, u, v))
    } else {
        None
    }
}

pub fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let l = dot3(v, v).sqrt().max(1e-8);
    [v[0] / l, v[1] / l, v[2] / l]
}
