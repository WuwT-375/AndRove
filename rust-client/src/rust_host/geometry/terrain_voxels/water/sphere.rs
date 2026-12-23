use super::{Immersion, PoolMesh, add3, scale3, sub3, dot3, length3, box_cut::cross};
use std::f64::consts::PI;

type V = [f64; 3];

// Integrate a unit ball against a closed oriented surface. Split each
// triangle into a signed fan from the projection of the ball center.
// Inside the disk, integrate planar triangles. Outside, replace each
// sector by the spherical patch subtended by the rest of the fan.
pub(super) fn shell(pool:&PoolMesh, center:V, radius:f64, omega:Option<V>) -> Option<Immersion> {
    if pool.faces.len()>512 || radius<=0. { return None; }
    let mut cut = Cut {omega,..Default::default()};
    let mut trace = 0.;
    let mut product = [0.;3];
    for &face in &pool.faces {
        let [a,b,c] = face.map(|p|scale3(sub3(p,center),radius.recip()));
        let n = cross(sub3(b,a),sub3(c,a));
        let normal = scale3(n,pool.winding/length3(n));
        let h = dot3(normal,a);
        if h.abs()>=1. {
            let [x,y,z] = [a,b,c].map(length3);
            cut.volume += pool.winding*2.*dot3(a,cross(b,c)).atan2(
                x*y*z+dot3(a,b)*z+dot3(b,c)*x+dot3(c,a)*y)/3.;
            continue;
        }
        let base = scale3(normal,h);
        let rr = 1.-h*h;
        let mut area = 0.;
        let mut weight = 0.;
        let mut first = [0.;3];
        let points = [a,b,c].map(|p|sub3(p,base));
        for i in 0..3 {
            let p = points[i];
            let d = sub3(points[(i+1)%3],p);
            let dd = dot3(d,d);
            if dd==0. {continue;}
            let mid = -dot3(p,d)/dd;
            let near = add3(p,scale3(d,mid));
            let span = ((rr-dot3(near,near)).max(0.)/dd).sqrt();
            let t = [0.,(mid-span).clamp(0.,1.),(mid+span).clamp(0.,1.),1.];
            for pair in t.windows(2) {
                if pair[0]==pair[1] {continue;}
                let u = add3(p,scale3(d,pair[0]));
                let v = add3(p,scale3(d,pair[1]));
            let det = pool.winding*dot3(normal,cross(u,v));
                if det==0. {continue;}
                let (uu,vv,uv) = (dot3(u,u),dot3(v,v),dot3(u,v));
                let m = scale3(add3(u,v),0.5);
                if dot3(m,m)<=rr {
                    area += det/2.;
                    weight += det*(rr/2.-(uu+vv+uv)/12.);
                    if omega.is_some() {
                        let k = det/60.;
                        first = add3(first,add3(scale3(u,k*(10.*rr-3.*uu-vv-2.*uv)),
                                                scale3(v,k*(10.*rr-3.*vv-uu-2.*uv))));
                    }
                } else {
                    let angle = det.atan2(uv);
                    area += rr*angle/2.;
                    weight += rr*rr*angle/4.;
                    if omega.is_some() {
                        let chord = sub3(scale3(v,vv.sqrt().recip()),scale3(u,uu.sqrt().recip()));
                        first = add3(first,scale3(cross(chord,normal),pool.winding*2.*rr*rr*rr.sqrt()/15.));
                    }
                    // Solid angle of fan minus that of the circular sector.
                    // At h=0 both are identical, including on a bank edge.
                    if h!=0. {
                        let z = h.abs();
                        let denom = ((uu+h*h).sqrt()+z)*((vv+h*h).sqrt()+z)+uv;
                        cut.volume += h.signum()*(2.*det.atan2(denom)-(1.-z)*angle)/3.;
                    }
                }
            }
        }
        cut.volume += h*area/3.;
        cut.slope += normal[1]*area;
        // The weight (1-|x|²) vanishes on the sphere, so only the
        // flat faces contribute to the first and second moments.
        cut.moment = add3(cut.moment,scale3(normal,-0.5*weight));
        if let Some(w)=omega {
            let q = add3(first,scale3(base,weight));
            trace += h*weight;
            product = add3(product,scale3(normal,dot3(w,q)));
        }
    }
    if let Some(w)=omega {
        // Integrate d_i[x_j(1-|x|²)] and eliminate the trace.
        cut.load = add3(scale3(w,0.4*cut.volume-0.3*trace),scale3(product,0.5));
    }
    let mut wet = cut.finish(center,radius);
    wet.shape_clipped = true;
    if wet.fraction>=1.-1e-12 { wet.fraction=1.; wet.gradient=0.; }
    Some(wet)
}

// A half-space has the most extreme centroid possible for its volume.
pub(super) fn plane(wet: &mut Immersion, pos: V, radius: f64) -> bool {
    let f = wet.fraction;
    let Some(axis) = [1, 0, 2]
        .into_iter()
        .find(|&i| ((wet.center[i] - pos[i]).abs() - radius * (1. - f)).abs() <= radius * 1e-8)
    else {
        return false;
    };
    let sign = (wet.center[axis] - pos[axis]).signum();
    wet.fraction = f * f * (3. - 2. * f);
    wet.gradient = if axis == 1 && sign < 0. {
        3. * f * (1. - f) / radius
    } else {
        0.
    };
    wet.center = pos;
    wet.center[axis] += sign * 3. * radius * (1. - f).powi(2) / (3. - 2. * f);
    true
}

// Oriented integrals of 1, x, z and optionally x², z², xz from the disk center.
fn quadrant(x: f64, z: f64, rr: f64, second: bool) -> [f64; 6] {
    if x == 0. || z == 0. {
        return [0.; 6];
    }
    let r = rr.sqrt();
    let a = x.abs().min(r);
    let b = z.abs().min(r);
    let mut area = a * b;
    let mut mx = area * a * 0.5;
    let mut mz = area * b * 0.5;
    let mut xx = area * a * a / 3.;
    let mut zz = area * b * b / 3.;
    let mut xz = area * area / 4.;
    if a * a + b * b > rr {
        // Full-height strip up to u, then the circular arc up to a.
        // At a clamped endpoint sqrt(rr)² may round below rr. The
        // complementary coordinate there is exactly zero.
        let u = if b == r { 0. } else { (rr - b * b).sqrt() };
        let v = if a == r { 0. } else { (rr - a * a).sqrt() };
        let angle = (a * b - u * v).atan2(a * u + b * v);
        area = 0.5 * (u * b + a * v + rr * angle);
        mx = 0.5 * u * u * b + (b.powi(3) - v.powi(3)) / 3.;
        mz = 0.5 * v * v * a + (a.powi(3) - u.powi(3)) / 3.;
        if second {
            // Integrate x² sqrt(rr-x²) between the two arc endpoints.
            let end = |x: f64, z: f64| x*z*(x*x-z*z);
            let arc = (rr*rr*angle + end(a,v) - end(u,b)) / 8.;
            xx = u.powi(3)*b/3. + arc;
            zz = v.powi(3)*a/3. + arc;
            xz -= (a*a + b*b - rr).powi(2) / 8.;
        }
    }
    [
        area * x.signum() * z.signum(),
        mx * z.signum(),
        mz * x.signum(),
        xx * x.signum() * z.signum(),
        zz * x.signum() * z.signum(),
        xz,
    ]
}

fn slice(lo: V, hi: V, y: f64) -> [f64; 6] {
    disk_slice(lo, hi, 1. - y * y, false)
}

pub(super) fn disk_slice(lo: V, hi: V, rr: f64, second: bool) -> [f64; 6] {
    let dx = hi[0] - lo[0];
    let dz = hi[2] - lo[2];
    let near = |i: usize| lo[i].max(-hi[i]).max(0.);
    if dx <= 0. || dz <= 0. || near(0).powi(2) + near(2).powi(2) >= rr {
        return [0.; 6];
    }
    // Subtracting four large quadrant integrals can erase a small
    // off-center patch completely. Integrate in patch coordinates instead.
    let far = |i: usize| hi[i].max(-lo[i]);
    if far(0).powi(2) + far(2).powi(2) <= rr {
        let area = dx * dz;
        let x = (lo[0] + hi[0]) * 0.5;
        let z = (lo[2] + hi[2]) * 0.5;
        return [area, area*x, area*z, area*(x*x + dx*dx/12.),
            area*(z*z + dz*dz/12.), area*x*z];
    }
    let margin = hi[0].min(-lo[0]).min(hi[2]).min(-lo[2]);
    if margin >= 0. && margin*margin >= rr {
        let area = PI * rr;
        let moment = area * rr * 0.25;
        return [area, 0., 0., moment, moment, 0.];
    }
    clipped_disk(lo, hi, rr, second)
}

fn clipped_disk(lo: V, hi: V, rr: f64, second: bool) -> [f64; 6] {
    let a = quadrant(hi[0], hi[2], rr, second);
    let b = quadrant(lo[0], hi[2], rr, second);
    let c = quadrant(hi[0], lo[2], rr, second);
    let d = quadrant(lo[0], lo[2], rr, second);
    std::array::from_fn(|i| a[i] - b[i] - c[i] + d[i])
}

#[derive(Default)]
pub(super) struct Cut {
    pub(super) omega: Option<V>,
    load: V,
    volume: f64,
    moment: V,
    slope: f64,
}

impl Cut {
    pub(super) fn add(&mut self, p: V, r: f64, a: V, b: V, sign: f64) {
        let lo: V = std::array::from_fn(|i| ((a[i] - p[i]) / r).max(-1.));
        let hi: V = std::array::from_fn(|i| ((b[i] - p[i]) / r).min(1.));
        if (0..3).any(|i| hi[i] <= lo[i]) {
            return;
        }
        let near = |i: usize| lo[i].max(-hi[i]).max(0.);
        let reach = 1. - near(0).powi(2) - near(2).powi(2);
        if reach <= near(1).powi(2) {
            return;
        }
        let far: V = std::array::from_fn(|i| hi[i].max(-lo[i]));
        let core = 1. - far[0]*far[0] - far[2]*far[2];
        if far[1]*far[1] <= core {
            self.interior(lo, hi, sign);
            return;
        }
        self.boundary(lo, hi, sign, reach, core);
    }

    fn interior(&mut self, lo: V, hi: V, sign: f64) {
        let size = sub3(hi, lo);
        let dv = sign * size[0] * size[1] * size[2];
        let mid = scale3(add3(lo, hi), 0.5);
        self.volume += dv;
        self.moment = add3(self.moment, scale3(mid, dv));
        if let Some(omega) = self.omega {
            let [x,y,z] = mid;
            let [xx,yy,zz] = size.map(|d| d*d/12.);
            let load = super::disk_load(omega, [xx+x*x, yy+y*y, zz+z*z, x*y, x*z, y*z]);
            self.load = add3(self.load, scale3(load, dv));
        }
    }

    fn boundary(&mut self, lo: V, hi: V, sign: f64, reach: f64, core: f64) {
        // When only one axis is clipped, integrate full disks along it.
        // Volume and both moments are polynomials of degree at most four,
        // so three Gauss points are exact even for a thin vertical bank.
        let near = |i: usize| lo[i].max(-hi[i]).max(0.);
        // A cut near a pole has a smaller disk. A neighboring cell wall
        // outside that disk doesn't split the cap, even inside its AABB.
        let slab = (0..3).find(|&i| {
            let rr = 1. - near(i).powi(2);
            (0..3).all(|j| i == j || (lo[j] <= 0. && hi[j] >= 0.
                && lo[j]*lo[j] >= rr && hi[j]*hi[j] >= rr))
        });
        if let Some(axis) = slab {
            let mid = (lo[axis] + hi[axis]) * 0.5;
            let half = (hi[axis] - lo[axis]) * 0.5;
            if axis == 1 {
                self.slope += sign * PI * (lo[1] - hi[1]) * (lo[1] + hi[1]);
            }
            let shift = half * (3_f64 / 5.).sqrt();
            for (x, weight) in [(mid-shift,5.), (mid,8.), (mid+shift,5.)] {
                let rr = (1.-x)*(1.+x);
                let dv = sign * PI * half * weight * rr / 9.;
                self.volume += dv;
                self.moment[axis] += dv * x;
                if let Some(omega) = self.omega {
                    let mut diagonal = [dv * (x*x + rr*0.25); 3];
                    diagonal[axis] = dv * rr * 0.5;
                    for i in 0..3 {
                        self.load[i] += diagonal[i] * omega[i];
                    }
                }
            }
            return;
        }
        let bottom = lo[1].max(-reach.sqrt());
        let top = hi[1].min(reach.sqrt());
        if top <= bottom {
            return;
        }
        self.slope += sign * (slice(lo, hi, top)[0] - slice(lo, hi, bottom)[0]);
        // Split where a disk passes a rectangle edge or corner. Without
        // these knots a narrow strip near a pole can fall between samples.
        let mut cuts = [0.; 18];
        cuts[0] = bottom;
        let mut count = 1;
        for x in [lo[0], 0., hi[0]] {
            if x == 0. && (lo[0] > 0. || hi[0] < 0.) { continue; }
            for z in [lo[2], 0., hi[2]] {
                if z == 0. && (lo[2] > 0. || hi[2] < 0.) { continue; }
                let rr = 1. - x * x - z * z;
                if rr <= 0. || rr == 1. {
                    continue;
                }
                let y = rr.sqrt();
                for at in [-y, y] {
                    if at > bottom && at < top {
                        cuts[count] = at;
                        count += 1;
                    }
                }
            }
        }
        cuts[count] = top;
        cuts[1..count].sort_unstable_by(f64::total_cmp);
        for pair in cuts[..=count].windows(2) {
            if pair[0] < pair[1] {
                // Each band ends at a corner crossing. If its midpoint
                // covers the far corner the entire band is a box.
                if ((pair[0] + pair[1]) * 0.5).powi(2) < core {
                    self.interior([lo[0],pair[0],lo[2]], [hi[0],pair[1],hi[2]], sign);
                } else {
                    self.band(lo, hi, pair[0], pair[1], sign);
                }
            }
        }
    }

    fn band(&mut self, lo: V, hi: V, bottom: f64, top: f64, sign: f64) {
        // Cluster samples near edge crossings: disk segments vary like
        // distance^1.5 there. A cubic map makes both endpoint slopes zero.
        // Snapshot cuts enter with the opposite sign.
        let mid = (bottom + top) * 0.5;
        let half = (top - bottom) * 0.5;
        for (node, weight) in [
            (0.1488743389816312, 0.2955242247147529),
            (0.4333953941292472, 0.2692667193099963),
            (0.6794095682990244, 0.2190863625159820),
            (0.8650633666889845, 0.1494513491505806),
            (0.9739065285171717, 0.0666713443086881),
        ] {
            let weight = weight * 1.5 * (1. - node * node);
            let node = node * (1.5 - 0.5 * node * node);
            for y in [mid - node * half, mid + node * half] {
                // The band was already clipped to the sphere and split
                // at full-rectangle crossings.
                let [area, x, z, xx, zz, xz] = clipped_disk(lo, hi, (1.-y)*(1.+y), self.omega.is_some());
                let w = weight * half * sign;
                if let Some(omega) = self.omega {
                    let load = super::disk_load(omega, [xx, area*y*y, zz, x*y, xz, y*z]);
                    self.load = add3(self.load, scale3(load, w));
                }
                self.volume += area * w;
                self.moment[0] += x * w;
                self.moment[1] += y * area * w;
                self.moment[2] += z * w;
            }
        }
    }

    pub(super) fn finish(self, p: V, r: f64) -> Immersion {
        if self.volume <= 1e-12 {
            return Immersion::default();
        }
        let scale = 0.75 / PI;
        Immersion {
            clip_plane: None,
            spin_load: self.omega.map(|w| scale3(super::center_load(
                w, self.load, self.moment, self.volume), r*r)),
            shape_clipped: false,
            fraction: (self.volume * scale).min(1.),
            gradient: self.slope.max(0.) * scale / r,
            center: std::array::from_fn(|i| p[i] + r * self.moment[i] / self.volume),
            touches: true,
            submerged: false,
        }
    }
}

#[test]
fn tiny_interior_disk_patches_retain_area_and_signed_moments() {
    let d = 2_f64.powi(-32);
    let lo = [-0.5, 0., 0.25];
    let hi = [-0.5+d, 0., 0.25+2.*d];
    let [area, x, z, xx, zz, xz] = disk_slice(lo, hi, 1., true);
    let cx = -0.5 + d/2.;
    let cz = 0.25 + d;
    assert_eq!(area, 2.*d*d);
    assert_eq!([x/area,z/area,xz/area], [cx,cz,cx*cz]);
    assert_eq!([xx/area,zz/area], [cx*cx,cz*cz]);
    assert_eq!(disk_slice(lo, hi, 0.1, true), [0.;6]);
}

#[test]
fn disk_moments_match_across_asymmetric_splits() {
    let rr = 0.7;
    let whole = disk_slice([-1.;3], [1.;3], rr, true);
    let left = disk_slice([-1.;3], [0.2,1.,1.], rr, true);
    let right = disk_slice([0.2,-1.,-1.], [1.;3], rr, true);
    for i in 0..6 {
        assert!((whole[i] - left[i] - right[i]).abs() < 1e-14);
    }
}

#[test]
fn spherical_boundary_cells_preserve_moments_when_split_and_drained() {
    let omega = [0.5, -2., 1.];
    let lo = [0.2, -1., 0.1];
    let hi = [0.6, 1., 0.5];
    let mut whole = Cut {omega:Some(omega), ..Default::default()};
    whole.add([0.;3], 1., lo, hi, 1.);
    let mut split = Cut {omega:Some(omega), ..Default::default()};
    split.add([0.;3], 1., lo, [0.6,0.25,0.5], 1.);
    split.add([0.;3], 1., [0.2,-0.25,0.1], hi, 1.);
    split.add([0.;3], 1., [0.2,-0.25,0.1], [0.6,0.25,0.5], -1.);
    assert!((whole.volume-split.volume).abs()<1e-12);
    assert!(length3(sub3(whole.moment,split.moment))<1e-12);
    assert!(length3(sub3(whole.load,split.load))<1e-12);
    assert!((whole.slope-split.slope).abs()<1e-12);
}

#[test]
fn interior_cells_and_signed_drains_have_box_moments() {
    let omega = [1.,-2.,3.];
    let mut cut = Cut { omega: Some(omega), ..Default::default() };
    let p = [50., 20., -12.];
    cut.add(p, 8., [48.,19.,-15.], [52.,21.,-9.], 1.);
    cut.add(p, 8., [48.,19.,-15.], [51.,21.,-9.], -1.);
    let wet = cut.finish(p, 8.);
    assert!((wet.fraction - 12.*0.75/(PI*512.)).abs()<1e-14);
    assert_eq!(wet.center, [51.5,20.,-12.]);
    assert_eq!(wet.gradient, 0.);
    let expected = [40./12., -74./12., 15./12.];
    assert!(length3(sub3(wet.spin_load.unwrap(),expected))<1e-12);
}

#[test]
fn spherical_water_slabs_preserve_volume_centroid_and_spin_under_axis_changes() {
    for (lower, upper) in [(-1.,0.),(-0.4,0.6),(0.99,1.),(-1.,0.82)] {
        let slab = |axis: usize, sign: f64| {
            let mut lo = [-1.;3];
            let mut hi = [1.;3];
            lo[axis] = if sign > 0. { lower } else { -upper };
            hi[axis] = if sign > 0. { upper } else { -lower };
            let mut omega = [1.;3];
            omega[axis] = 2.;
            let mut cut = Cut { omega: Some(omega), ..Default::default() };
            cut.add([0.;3],1.,lo,hi,1.);
            let wet = cut.finish([0.;3],1.);
            let spin = wet.spin_load.unwrap();
            [wet.fraction, sign*wet.center[axis], spin[axis], spin[(axis+1)%3]]
        };
        let reference = slab(1,1.);
        for axis in [0,2] {
            for sign in [-1.,1.] {
                let actual = slab(axis,sign);
                for (a,b) in actual.into_iter().zip(reference) {
                    assert!((a-b).abs()<1e-10,"{lower}..{upper}: {actual:?} vs {reference:?}");
                }
            }
        }
    }
}

#[test]
fn off_center_sphere_cuts_match_independent_vertical_columns() {
    for (lo, hi) in [
        ([-0.2, -0.8, 0.3], [0.7, 0.45, 0.9]),
        ([0.45, -1., -0.73], [1., 1., 0.21]),
        ([-0.99, 0.2, -0.98], [0.98, 0.99, 0.93]),
    ] {
        let mut cut = Cut::default();
        let omega = [-0.8, 0.45, 1.1];
        cut.omega = Some(omega);
        let mut load = [0.; 3];
        cut.add([0.; 3], 1., lo, hi, 1.);
        let mut reference = [0.; 4];
        let n = 600;
        let dx = (hi[0] - lo[0]) / n as f64;
        let dz = (hi[2] - lo[2]) / n as f64;
        for i in 0..n {
            for j in 0..n {
                let x = lo[0] + dx * (i as f64 + 0.5);
                let z = lo[2] + dz * (j as f64 + 0.5);
                let y = (1. - x * x - z * z).max(0.).sqrt();
                let a = lo[1].max(-y);
                let b = hi[1].min(y);
                let dv = (b - a).max(0.) * dx * dz;
                let y = (a + b) * 0.5;
                let yy = y*y + (b-a).powi(2)/12.;
                let column = super::disk_load(omega, [x*x,yy,z*z,x*y,x*z,y*z]);
                load = add3(load, scale3(column, dv));
                for (m, c) in reference.iter_mut().zip([1., x, (a + b) * 0.5, z]) {
                    *m += dv * c;
                }
            }
        }
        let actual = [cut.volume, cut.moment[0], cut.moment[1], cut.moment[2]];
        for (a,b) in cut.load.into_iter().zip(load) {
            assert!((a-b).abs() < 0.0002, "{a} vs {b}");
        }
        for (value, expected) in actual.into_iter().zip(reference) {
            assert!(
                (value - expected).abs() < 0.0002,
                "{actual:?} vs {reference:?}"
            );
        }
    }
}
