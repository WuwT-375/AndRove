//! Integrate circular sections normal to a tilted cylinder's axis.
use super::*;
use crate::rust_host::frame_phases::local_physics::{disc_integral, disc_patch};
type V = [f64; 3];

// For full coverage, overlap is harmless: the strip and both complete
// end ellipses must all be wet. Stretch the water along the horizontal
// axle to turn each ellipse into a disk without tessellating its rim.
pub(super) fn shell_overhead(body:box_cut::Bounds,center:V,pool:&PoolMesh)->Option<bool> {
    let [x,y,z]=body.axes[0];
    let horizontal=x.hypot(z);
    if horizontal==0. || pool.faces.len()>512 {return None;}
    let u=[x/horizontal,0.,z/horizontal];
    let v=[-u[2],0.,u[0]];
    let up=[0.,1.,0.];
    let h=body.half[0]*horizontal;
    let r=body.half[1];
    let strip=box_cut::Bounds {shape:1,center,axes:[u,up,v],half:[h,CELL_SIZE*0.5,r]};
    let middle=strip.in_shell(pool,None)?.fraction;
    if middle<1.-1e-9 {return Some(false);}
    let k=y.abs();
    if k==0. {return Some(true);}
    let mut stretched=PoolMesh {low:[f64::INFINITY;3],high:[f64::NEG_INFINITY;3],
        faces:Vec::with_capacity(pool.faces.len()),winding:pool.winding,index:vec![],drained:vec![]};
    for face in &pool.faces {
        let points=face.map(|p|{
            let d=sub3(p,center);
            let q=[dot3(d,u)/k,d[1],dot3(d,v)];
            for i in 0..3 {
                stretched.low[i]=stretched.low[i].min(q[i]);
                stretched.high[i]=stretched.high[i].max(q[i]);
            }
            q
        });
        stretched.faces.push(points);
    }
    for x in [-h/k,h/k] {
        let end=integrate_shell(&stretched,[x,0.,0.],up,CELL_SIZE*0.5,r,None,4)?;
        if end.fraction<1.-1e-9 {return Some(false);}
    }
    Some(true)
}

// In plan view the cylinder is an ellipse swept along the projected axis.
// Clip the middle strip and two half-ellipses independently. The latter
// become half-disks after undoing the axial foreshortening.
pub(super) fn overhead(
    body: box_cut::Bounds,
    top: f64,
    visit: impl FnOnce(&mut dyn FnMut(V, V, f64)),
) -> bool {
    let [x, y, z] = body.axes[0];
    let horizontal = x.hypot(z);
    if horizontal == 0. {
        return false;
    }
    let u = [x / horizontal, 0., z / horizontal];
    let v = [-u[2], 0., u[0]];
    let h = body.half[0] * horizontal;
    let r = body.half[1];
    let k = y.abs();
    let total = (4. * h * r + std::f64::consts::PI * r * r * k) * CELL_SIZE;
    let mut covered = 0.;
    visit(&mut |a, b, sign| {
        let depth = b[1].min(top + CELL_SIZE) - a[1].max(top);
        if depth <= 0. {
            return;
        }
        let lo = sub3(a, body.center);
        let hi = sub3(b, body.center);
        let limits = [
            ([1., 0., 0.], hi[0]),
            ([-1., 0., 0.], -lo[0]),
            ([0., 0., 1.], hi[2]),
            ([0., 0., -1.], -lo[2]),
        ];
        let mut area = 0.;
        for side in [0., -1., 1.] {
            let (left, right) = if side == 0. {
                (-h, h)
            } else if k == 0. {
                continue;
            } else {
                (side * h, side * (h + k * r))
            };
            let mut poly = [[0.; 3]; 10];
            for (i, (s, t)) in [(left, -r), (right, -r), (right, r), (left, r)]
                .into_iter()
                .enumerate()
            {
                poly[i] = add3(scale3(u, s), scale3(v, t));
            }
            let n = box_cut::Cut::clip(&mut poly, 4, &limits);
            if n < 3 {
                continue;
            }
            if side == 0. {
                area += box_cut::projected_area(&poly[..n]);
            } else {
                for p in &mut poly[..n] {
                    *p = [(dot3(*p, u) - side * h) / k, dot3(*p, v), 0.];
                }
                if let Some((_, disk)) = disc_patch([0.; 3], r, [0., 0., 1.], &poly[..n]) {
                    area += disk * k;
                }
            }
        }
        covered += sign * area * depth;
    });
    total > 0. && covered >= total * (1. - 1e-9)
}

fn section(body: box_cut::Bounds, lo: V, hi: V, t: f64, omega: Option<V>) -> Option<(V, f64, f64, V)> {
    let [axis, u, v] = body.axes;
    let r = body.half[1];
    let center = scale3(axis, t);
    let mut poly = [[0.; 3]; 10];
    for (i, (x, y)) in [(-r, -r), (r, -r), (r, r), (-r, r)].into_iter().enumerate() {
        poly[i] = add3(center, add3(scale3(u, x), scale3(v, y)));
    }
    let mut n = 4;
    // Clip the enclosing square first. Clip Y last, measuring both water
    // boundary chords before any truncation by the other Y plane.
    let mut slope = 0.;
    for i in [0, 2, 1] {
        for (limit, side) in [(lo[i], -1.), (hi[i], 1.)] {
            let old = poly;
            let mut a = old[n - 1];
            let mut d = (a[i] - limit) * side;
            let count = n;
            n = 0;
            let mut start = None;
            for &b in &old[..count] {
                let next = (b[i] - limit) * side;
                if (d > 0.) != (next > 0.) {
                    let point = add3(a, scale3(sub3(b, a), d / (d - next)));
                    poly[n] = point;
                    n += 1;
                    if i == 1 {
                        if let Some(first) = start {
                            let edge = sub3(point, first);
                            let len = length3(edge);
                            let radial = (axis[0]*axis[0] + axis[2]*axis[2]).sqrt();
                            if len > 1e-12 && radial > 1e-9 {
                                let offset = sub3(center, first);
                                let mid = dot3(offset, edge) / len;
                                let width =
                                    (r * r - dot3(offset, offset) + mid * mid).max(0.).sqrt();
                                slope += side
                                    * ((mid + width).min(len) - (mid - width).max(0.)).max(0.)
                                    / radial;
                            }
                        } else {
                            start = Some(point);
                        }
                    }
                }
                if next <= 0. {
                    poly[n] = b;
                    n += 1;
                }
                a = b;
                d = next;
            }
            if n < 3 {
                return None;
            }
        }
    }
    let (centroid, area, load) = disc_integral(center, r, axis, &poly[..n], omega)?;
    Some((centroid, area, slope, load))
}

// Slice a closed pool along the axle. Each oriented triangle contributes
// one edge to the section polygon. Signed disk fans around the axle
// cancel outside the pool, even for disconnected or concave sections.
pub(super) fn shell(pool:&PoolMesh, center:V, axis:V, h:f64, r:f64, omega:Option<V>) -> Option<Immersion> {
    integrate_shell(pool,center,axis,h,r,omega,1)
}

fn integrate_shell(pool:&PoolMesh, center:V, axis:V, h:f64, r:f64, omega:Option<V>, subdivisions:usize) -> Option<Immersion> {
    if pool.faces.len()>512 || h<=0. || r<=0. {return None;}
    let axis = scale3(axis,length3(axis).recip());
    let norm = 1./(2.*h*std::f64::consts::PI*r*r);
    let mut cut = CylinderCut {omega,..Default::default()};
    for &face in &pool.faces {
        let points = face.map(|p|sub3(p,center));
        let [a,b,c] = points;
        let normal = box_cut::cross(sub3(b,a),sub3(c,a));
        let normal = scale3(normal,pool.winding/length3(normal));
        let along = dot3(axis,normal);
        let tangent = box_cut::cross(axis,normal);
        let radial = length3(tangent);
        let height = dot3(a,normal);
        let times = points.map(|p|dot3(axis,p));
        if radial<1e-12 {
            // A face parallel to an end cap contributes only to the
            // waterline derivative, never an interval of cross sections.
            if times[0].abs()<h {
                if let Some((_,area))=disc_patch(scale3(axis,times[0]),r,axis,&points) {
                    cut.slope += norm*normal[1]*area;
                }
            }
            continue;
        }
        let start = (-h).max(times.into_iter().fold(f64::INFINITY,f64::min));
        let end = h.min(times.into_iter().fold(f64::NEG_INFINITY,f64::max));
        if start>=end {continue;}
        // Split at vertices, face tangencies and edge/rim crossings.
        let mut knots = [0.;13];
        knots[0]=start;
        knots[1]=end;
        let mut count=2;
        let mut split=|t:f64| {
            if t>start && t<end {knots[count]=t; count+=1;}
        };
        if along.abs()>1e-12 {
            split((height-r*radial)/along);
            split((height+r*radial)/along);
        }
        for i in 0..3 {
            let j=(i+1)%3;
            split(times[i]);
            let p=sub3(points[i],scale3(axis,times[i]));
            let d=sub3(sub3(points[j],scale3(axis,times[j])),p);
            let dd=dot3(d,d);
            if dd==0. {continue;}
            let mid=-dot3(d,p)/dd;
            let near=add3(p,scale3(d,mid));
            let span=((r*r-dot3(near,near)).max(0.)/dd).sqrt();
            for f in [mid-span,mid+span] {
                if f>0. && f<1. {split(times[i]+f*(times[j]-times[i]));}
            }
        }
        knots[..count].sort_unstable_by(f64::total_cmp);
        // Stretched sensor caps need finer quadrature to distinguish full
        // coverage at the 1e-9 threshold. Keep force integration unchanged.
        for pair in knots[..count].windows(2).flat_map(|bounds| {
            let at=move |i:usize| bounds[0]+(bounds[1]-bounds[0])*(i as f64/subdivisions as f64);
            (0..subdivisions).map(move |i|[at(i),if i+1==subdivisions {bounds[1]} else {at(i+1)}])
        }) {
            if pair[1]-pair[0]<=1e-14*h {continue;}
            let mid=(pair[0]+pair[1])*0.5;
            let half=(pair[1]-pair[0])*0.5;
            let mut edges=[(0,0);2];
            let mut n=0;
            for i in 0..3 {
                let j=(i+1)%3;
                if (times[i]>mid)!=(times[j]>mid) {edges[n]=(i,j);n+=1;}
            }
            if n!=2 {continue;}
            for (u,w) in GAUSS {
                let node = u*(1.5-0.5*u*u);
                let weight = w*half*norm*1.5*(1.-u*u);
                for t in [mid-half*node,mid+half*node] {
                    let origin=scale3(axis,t);
                    let [p,q]=edges.map(|(i,j)|add3(points[i],scale3(sub3(points[j],points[i]),
                        (t-times[i])/(times[j]-times[i]))));
                    let (p,q)=if dot3(sub3(q,p),tangent)>=0. {(p,q)} else {(q,p)};
                    let direction=scale3(tangent,radial.recip());
                    let dist=(height-t*along)/radial;
                    let reach=(r*r-dist*dist).max(0.).sqrt();
                    let width=dot3(q,direction).min(reach)-dot3(p,direction).max(-reach);
                    cut.slope+=weight*normal[1]*width.max(0.)/radial;
                    if let Some((centroid,area,load))=disc_integral(origin,r,axis,&[origin,p,q],omega) {
                        let signed=weight*dist.signum();
                        cut.fraction+=signed*area;
                        cut.moment=add3(cut.moment,scale3(centroid,signed*area));
                        cut.load=add3(cut.load,scale3(load,signed));
                    }
                }
            }
        }
    }
    let mut wet=cut.finish(center);
    wet.shape_clipped=true;
    // Independent quadrature of opposite fans can leave a tiny residual
    // outside the rim. Verify contact before applying a force there;
    // don't round away a genuinely shallow submerged slice.
    if wet.fraction>0. && wet.fraction<1e-6 {
        let helper=if axis[0].abs()<0.9 {[1.,0.,0.]} else {[0.,1.,0.]};
        let u=box_cut::cross(axis,helper);
        let u=scale3(u,length3(u).recip());
        let axes=[axis,u,box_cut::cross(axis,u)];
        let part=PosedPrimitive {position:center,size:[2.*h,2.*r,2.*r],shape:2,
            rotation:std::array::from_fn(|i|axes[i%3][i/3])};
        if part_queries::shell_contact(&pool.faces,part_queries::ShellProbe::Part(&part))==Some(false) {
            return Some(Immersion {shape_clipped:true,..Default::default()});
        }
    }
    Some(wet)
}

pub(super) const GAUSS: [(f64,f64);5] = [
    (0.1488743389816312, 0.2955242247147529),
    (0.4333953941292472, 0.2692667193099963),
    (0.6794095682990244, 0.2190863625159820),
    (0.8650633666889845, 0.1494513491505806),
    (0.9739065285171717, 0.0666713443086881),
];

pub(super) fn add(cut: &mut CylinderCut, body: box_cut::Bounds, a: V, b: V, sign: f64) {
    let axis = body.axes[0];
    let [h, r, _] = body.half;
    let lo = sub3(a, body.center);
    let hi = sub3(b, body.center);
    let mut start = -h;
    let mut end = h;
    // Six plane tangencies, eight corners, two roots per edge, one end.
    let mut cuts = [0.; 39];
    let mut n = 0;
    // Split at disk tangencies and projected cell corners. This keeps
    // narrow wet intervals from disappearing between integration nodes.
    for i in 0..3 {
        let span = r * axis[(i+1)%3].hypot(axis[(i+2)%3]);
        if axis[i].abs() < 1e-12 {
            if hi[i] <= -span || lo[i] >= span {
                return;
            }
            continue;
        }
        let x = (lo[i] - span) / axis[i];
        let y = (hi[i] + span) / axis[i];
        start = start.max(x.min(y));
        end = end.min(x.max(y));
        for t in [(lo[i] + span) / axis[i], (hi[i] - span) / axis[i]] {
            cuts[n] = t;
            n += 1;
        }
    }
    if end <= start {
        return;
    }
    for k in 0..8 {
        let point = std::array::from_fn(|i| if k & (1 << i) == 0 { lo[i] } else { hi[i] });
        cuts[n] = dot3(axis, point);
        n += 1;
        // A grazing cell edge can enter and leave the curved side without
        // any vertex entering the cylinder. Solve its radial quadratic.
        for i in 0..3 {
            if k & (1 << i) != 0 {
                continue;
            }
            let along = dot3(axis, point);
            let qa = 1. - axis[i] * axis[i];
            if qa < 1e-12 {
                continue;
            }
            let qb = point[i] - axis[i] * along;
            let qc = dot3(point, point) - along * along - r * r;
            let disc = qb * qb - qa * qc;
            if disc <= 0. {
                continue;
            }
            for d in [(-qb - disc.sqrt()) / qa, (-qb + disc.sqrt()) / qa] {
                if d > 0. && d < hi[i] - lo[i] {
                    cuts[n] = along + d * axis[i];
                    n += 1;
                }
            }
        }
    }
    cuts[n] = end;
    cuts[..=n].sort_unstable_by(f64::total_cmp);
    let scale = sign / (2. * h * std::f64::consts::PI * r * r);
    for &stop in &cuts[..=n] {
        if stop <= start {
            continue;
        }
        if stop > end {
            break;
        }
        let half = (stop - start) * 0.5;
        let mid = start + half;
        // Chords grow like sqrt(distance) at tangencies. A cubic map
        // with zero derivative at both endpoints removes that singularity
        // before Gauss integration, even across wide, thin water layers.
        for (u, w) in GAUSS {
            let node = u * (1.5 - 0.5*u*u);
            let weight = w * half * scale * 1.5 * (1. - u*u);
            for t in [mid - half * node, mid + half * node] {
                if let Some((p, area, slope, load)) = section(body, lo, hi, t, cut.omega) {
                    if cut.omega.is_some() {
                        cut.load = add3(cut.load, scale3(load, weight));
                    }
                    cut.fraction += weight * area;
                    cut.moment = add3(cut.moment, scale3(p, weight * area));
                    cut.slope += weight * slope;
                }
            }
        }
        start = stop;
    }
}

#[test]
fn upright_rounded_axis_keeps_waterline_gradient() {
    let body = box_cut::Bounds {
        axes: [[0.0001, 1., 0.], [-1., 0.0001, 0.], [0., 0., 1.]],
        center: [0.; 3],
        half: [1., 1., 1.],
        shape: 2,
    };
    let mut cut = CylinderCut::default();
    add(&mut cut, body, [-2.; 3], [2., 0., 2.], 1.);
    assert!((cut.fraction - 0.5).abs() < 1e-6);
    assert!((cut.slope - 0.5).abs() < 1e-4, "{}", cut.slope);
}

#[test]
fn projected_cylinder_partition_tracks_signed_water_edits() {
    for i in 0..48 {
        let (s, c) = (i as f64 * 0.37).sin_cos();
        let (u, v) = (i as f64 * 0.19).sin_cos();
        let body = box_cut::Bounds {
            axes: [[c * v, s, -c * u], [-s * v, c, s * u], [u, 0., v]],
            center: [0.03, 0., -0.02],
            half: [1.65, 0.83, 0.83],
            shape: 2,
        };
        for restore in [false, true] {
            let full = overhead(body, 0., |visit| {
                for x in [-3., 0.] {
                    for z in [-3., 0.] {
                        visit([x, 0., z], [x + 3., CELL_SIZE, z + 3.], 1.);
                    }
                }
                visit([0., 0., 0.], [3., CELL_SIZE, 3.], -1.);
                if restore {
                    visit([0., 0., 0.], [3., CELL_SIZE, 3.], 1.);
                }
            });
            assert_eq!(full, restore, "rotation {i}");
        }
    }
}

#[test]
fn partition_of_inclined_cylinder_preserves_volume_and_center() {
    for i in 1..17 {
        let (s, c) = (i as f64 * 0.21).sin_cos();
        let (u, v) = (i as f64 * 0.38).sin_cos();
        let body = box_cut::Bounds {
            axes: [[c * v, s * v, -u], [-s, c, 0.], [u * c, u * s, v]],
            center: [0.23, -0.13, 0.31],
            half: [1.65, 0.83, 0.83],
            shape: 2,
        };
        let mut cut = CylinderCut::default();
        let w = [-0.7, 1.2, 0.3];
        cut.omega = Some(w);
        for k in 0..8 {
            let a = std::array::from_fn(|i| if k & (1 << i) == 0 { -3. } else { 0. });
            add(&mut cut, body, a, a.map(|x| x + 3.), 1.);
        }
        assert!((cut.fraction - 1.).abs() < 1e-4, "{i}: {}", cut.fraction);
        assert!(length3(cut.moment) < 1e-4, "{i}: {:?}", cut.moment);
        assert!(cut.slope.abs() < 0.005, "{i}: {}", cut.slope);
        let side = body.half[0].powi(2)/3. + body.half[1].powi(2)/4.;
        let axial = body.half[1].powi(2)/2.;
        let axis = body.axes[0];
        let expected = add3(scale3(w, side), scale3(axis, (axial-side)*dot3(axis,w)));
        assert!(length3(sub3(cut.load, expected)) < 0.0003, "{i}: {:?} vs {expected:?}", cut.load);
    }
}
