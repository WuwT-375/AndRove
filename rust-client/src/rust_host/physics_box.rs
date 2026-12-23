//! Oriented box contacts. Test face and edge axes, then clip the opposing
//! face to the reference rectangle to find the center of pressure.
use super::*;
type V = [f64; 3];

#[derive(Clone, Copy)]
struct BoxPose {
    center: V,
    axes: [V; 3],
    half: V,
}

impl BoxPose {
    fn new(b: &SimulatedAssembly) -> Self {
        Self::from_frame(b.pos, b.rot, b.collision_half())
    }
    fn from_frame(center: V, rot: [f64; 9], half: V) -> Self {
        // Input CFrames are stored at float precision. Normalize the basis
        // as a whole so parallel faces agree on their support plane.
        let r = &orthonormalize(rot);
        Self {
            center,
            axes: [col0(r), col1(r), [r[2], r[5], r[8]]].map(normalize3),
            half,
        }
    }
    fn radius(&self, n: V) -> f64 {
        (0..3)
            .map(|k| self.half[k] * dot3(self.axes[k], n).abs())
            .sum()
    }
    fn edge(&self, k: usize, n: V) -> V {
        let mut p = self.center;
        for i in 0..3 {
            if i != k {
                p = add3(
                    p,
                    scale3(self.axes[i], self.half[i].copysign(dot3(self.axes[i], n))),
                );
            }
        }
        p
    }
}

// A clipped quadrilateral gains at most one vertex per plane.
pub(super) fn clip(poly: &mut [V; 10], count: usize, normal: V, limit: f64) -> usize {
    if count == 0 {
        return 0;
    }
    let old = *poly;
    let mut prev = old[count - 1];
    let mut d = dot3(prev, normal) - limit;
    let mut len = 0;
    for &p in &old[..count] {
        let next = dot3(p, normal) - limit;
        if (d > 0.) != (next > 0.) {
            poly[len] = add3(prev, scale3(sub3(p, prev), d / (d - next)));
            len += 1;
        }
        if next <= 0. {
            poly[len] = p;
            len += 1;
        }
        prev = p;
        d = next;
    }
    len
}

// Sort where triangle centers spread out. Prefix maxima keep long triangles in range
// even when shorter triangles end earlier. Small patches stay unsorted.
struct SupportIndex<'a> {
    triangles: &'a [[V;3]],
    axis: usize,
    projection: Option<V>,
    secondary: usize,
    spans: Vec<(f64,f64,usize)>,
}

impl<'a> SupportIndex<'a> {
    fn new(tris: &'a [[V;3]]) -> Self {
        if tris.len()<32 {
            return Self { triangles:tris, axis:0, projection:None, secondary:1, spans:Vec::new() };
        }
        let mut low = [f64::INFINITY;3];
        let mut high = [f64::NEG_INFINITY;3];
        for t in tris {
            for i in 0..3 {
                let (lo,hi) = Self::span(t,i);
                let center = (lo+hi)*0.5;
                low[i] = low[i].min(center);
                high[i] = high[i].max(center);
            }
        }
        let width = sub3(high,low);
        let axis = (0..3).max_by(|&a,&b| width[a].total_cmp(&width[b])).unwrap();
        let secondary = (0..3).filter(|&i| i!=axis)
            .max_by(|&a,&b| width[a].total_cmp(&width[b])).unwrap();
        // Narrow strips can overlap along every world axis after rotation.
        // Try the in-plane perpendicular to a long edge, but only use it
        // if it narrows the spans relative to the overall spread.
        let projection = Self::strip_axis(tris,axis,width[axis]);
        let mut spans: Vec<_> = tris.iter().enumerate().map(|(i,t)| {
            let (lo,hi) = Self::primary(t,axis,projection);
            (lo,hi,i)
        }).collect();
        spans.sort_unstable_by(|a,b| a.0.total_cmp(&b.0).then(a.2.cmp(&b.2)));
        let mut end = f64::NEG_INFINITY;
        for span in &mut spans {
            end = end.max(span.1);
            span.1 = end;
        }
        Self { triangles:tris, axis,projection,secondary,spans }
    }

    fn strip_axis(tris: &[[V;3]], axis:usize, spread:f64) -> Option<V> {
        let [a,b,c] = tris[tris.len()/2];
        let ab = sub3(b,a);
        let ac = sub3(c,a);
        let normal = cross3(ab,ac);
        let mut edges = [ab,ac,sub3(c,b)];
        edges.sort_unstable_by(|&p,&q| dot3(p,p).total_cmp(&dot3(q,q)));
        let edge = edges[1];
        if len3(normal)*8. >= dot3(edge,edge) { return None; }
        let v = cross3(normal,edge);
        let len = len3(v);
        if len <= 1e-18 { return None; }
        let dir = scale3(v,1./len);
        let mut old = 0.;
        let mut new = 0.;
        let (mut low,mut high) = (f64::INFINITY,f64::NEG_INFINITY);
        for t in tris.iter().step_by((tris.len()/32).max(1)) {
            let (a,b) = Self::span(t,axis);
            old += b-a;
            let (a,b) = Self::primary(t,axis,Some(dir));
            new += b-a;
            low = low.min(a+b);
            high = high.max(a+b);
        }
        (new*spread*2. < old*(high-low)*0.5).then_some(dir)
    }

    fn primary(t: &[V;3], axis:usize, projection:Option<V>) -> (f64,f64) {
        let Some(dir) = projection else { return Self::span(t,axis) };
        let [a,b,c] = t.map(|p| dot3(p,dir));
        (a.min(b).min(c),a.max(b).max(c))
    }

    fn span(t: &[V;3], k:usize) -> (f64,f64) {
        (t[0][k].min(t[1][k]).min(t[2][k]),t[0][k].max(t[1][k]).max(t[2][k]))
    }

    fn candidates(&self, tri: &[V;3], count:usize) -> impl Iterator<Item=usize> + '_ {
        let range = if self.spans.is_empty() { 0..count } else {
            let (lo,hi) = Self::primary(tri,self.axis,self.projection);
            let start = self.spans.partition_point(|s| s.1+4e-6 < lo);
            let end = self.spans.partition_point(|s| s.0 <= hi+4e-6);
            start..end
        };
        // A row of tiles shares the same primary span. Reject other
        // columns before charging polygon subtraction or pair clipping.
        let (lo,hi) = Self::span(tri,self.secondary);
        range.filter_map(move |i| {
            let Some(&(_,_,j)) = self.spans.get(i) else { return Some(i) };
            if j >= count { return None; }
            let (a,b) = Self::span(&self.triangles[j],self.secondary);
            (a <= hi+4e-6 && b+4e-6 >= lo).then_some(j)
        })
    }
}

// Remove previously covered portions of coplanar convex supports. A
// triangle minus another triangle splits into at most three convex
// strips. Triangulate each strip before the next subtraction so the
// clipping scratch stays bounded, even for repeated overlapping hulls.
fn unique_support(
    mesh: &geometry::FixedGeometry, point: V, normal: V, region: (V,V),
) -> Option<Vec<[V;3]>> {
    let triangles: Vec<_> = mesh.contact_triangles(point,normal,region).take(4097)
        .map(|tri| tri.map(|p|sub3(p,point))).collect();
    if triangles.len()>4096 { return None; }
    let index = SupportIndex::new(&triangles);
    let mut covered = vec![None;triangles.len()];
    let mut result = Vec::new();
    let mut pending = Vec::new();
    let mut next = Vec::new();
    let mut budget = 65536usize;
    for (i,&local) in triangles.iter().enumerate() {
        pending.push(local);
        for j in index.candidates(&local,i) {
            if pending.is_empty() { break; }
            let Some(planes) = &covered[j] else { continue };
            budget = budget.checked_sub(pending.len())?;
            for fragment in pending.drain(..) {
                let planes: &[(V,f64);3] = planes;
                if planes.iter().any(|&(axis,d)|
                    fragment.iter().all(|&v| dot3(axis,v) >= d-1e-10))
                {
                    next.push(fragment);
                    continue;
                }
                let mut inside = [[0.;3];10];
                inside[..3].copy_from_slice(&fragment);
                let mut count = 3;
                for &(axis,d) in planes {
                    let mut outside = inside;
                    let len = clip(&mut outside,count,scale3(axis,-1.),-d);
                    for i in 2..len {
                        let [a,b,c] = [outside[0],outside[i-1],outside[i]];
                        if dot3(normal,cross3(sub3(b,a),sub3(c,a))).abs()>1e-12 {
                            next.push([a,b,c]);
                        }
                    }
                    count = clip(&mut inside,count,axis,d);
                    if count < 3 { break; }
                }
                if next.len()>4096 { return None; }
            }
            std::mem::swap(&mut pending,&mut next);
        }
        if pending.is_empty() { continue; }
        if result.len()+pending.len()>4096 { return None; }
        result.extend(pending.drain(..).map(|tri| tri.map(|p| add3(p,point))));
        covered[i] = Some(std::array::from_fn(|i| {
            let a = local[i];
            let mut axis = normalize3(cross3(sub3(local[(i+1)%3],a),normal));
            if dot3(axis,sub3(local[(i+2)%3],a))>0. { axis = scale3(axis,-1.); }
            (axis,dot3(axis,a))
        }));
    }
    Some(result)
}

fn support_triangles(mesh: &geometry::FixedGeometry, point: V, normal: V, region: (V,V))
    -> impl Iterator<Item=[V;3]> + '_
{
    let compound = mesh.compound_hulls();
    let unique = compound.then(|| unique_support(mesh,point,normal,region)).flatten();
    unique.into_iter().flatten().chain(
        (!compound).then(|| mesh.contact_triangles(point,normal,region)).into_iter().flatten()
    )
}

// Intersect the coplanar support triangles, keeping disconnected pieces
// separate. The pressure centroid may lie in the gap between two feet.
pub(super) fn mesh_pair_face(source:&geometry::FixedGeometry,target:&geometry::FixedGeometry,
    point:V,normal:V)->summaries::Face {
    translated_mesh_pair_face(source,target,point,normal,[0.;3])
}

// Work relative to the contact point in each pose. This translates
// the contact plane back to the start without copying mesh vertices.
pub(super) fn translated_mesh_pair_face(
    source: &geometry::FixedGeometry, target: &geometry::FixedGeometry,
    point: V, normal: V, translation: V,
) -> summaries::Face {
    mesh_pair_patch(source,target,point,normal,translation, |_| {})
}

pub(super) fn mesh_pair_patch(
    source: &geometry::FixedGeometry, target: &geometry::FixedGeometry,
    point: V, normal: V, translation: V, emit: impl FnMut(V),
) -> summaries::Face {
    oriented_mesh_patch(source,target,point,normal,translation,IDENTITY_ROT,emit)
}

// Source pose in the target frame. Query each mesh's own index, then
// transform only the triangles on the contact plane into a common frame.
pub(super) fn oriented_mesh_patch(
    source: &geometry::FixedGeometry, target: &geometry::FixedGeometry,
    point: V, normal: V, translation: V, rotation: [f64;9], mut emit: impl FnMut(V),
) -> summaries::Face {
    let fallback=summaries::Face{point,normal,area:0.,length:0.};
    let mut fixed=Vec::new();
    let inverse = transpose_mat(&rotation);
    let region = |mesh: &geometry::FixedGeometry, rot: &[f64;9], shift: V| {
        if *rot == IDENTITY_ROT { return mesh.translated_bounds(shift); }
        let (lo,hi) = mesh.translated_bounds([0.;3]);
        let center = add3(shift, mul_mat_vec(rot,scale3(add3(lo,hi),0.5)));
        let extent = world_extents(rot,scale3(sub3(hi,lo),0.5));
        (sub3(center,extent),add3(center,extent))
    };
    let footprint = region(source,&rotation,translation);
    let start_point = mul_mat_vec(&inverse, sub3(point,translation));
    let start_region = region(target,&inverse,mul_mat_vec(&inverse,scale3(translation,-1.)));
    // Both sides are measured from the same impact point in their
    // respective poses. Swap only the clipping roles, never the output
    // normal or origin. Stream the larger mesh instead of buffering it.
    let a = (source,start_point,mul_mat_vec(&inverse,scale3(normal,-1.)),start_region,rotation);
    let b = (target,point,normal,footprint,IDENTITY_ROT);
    let (mut indexed,mut streamed) = if target.contact_piece_count() > source.contact_piece_count() {
        (a,b)
    } else { (b,a) };
    let mut budget=65536usize;
    let mut area=0.;
    let mut moment=[0.;3];
    let coplanar = |(mesh,origin,axis,region,rot)| {
        support_triangles(mesh,origin,axis,region).filter_map(move |tri| {
            let local = tri.map(|p| {
                let offset = sub3(p,origin);
                if rot == IDENTITY_ROT { offset } else { mul_mat_vec(&rot,offset) }
            });
            local.iter().all(|&p|dot3(p,normal).abs()<=2e-6).then_some(local)
        })
    };
    let mut triangles = coplanar(indexed).peekable();
    fixed.extend(triangles.by_ref().take(4096));
    if triangles.peek().is_some() {
        // The smaller mesh can have more triangles on the contact plane.
        std::mem::swap(&mut indexed,&mut streamed);
        triangles = coplanar(indexed).peekable();
        fixed.clear();
        fixed.extend(triangles.by_ref().take(4096));
    }
    // If neither side fits, retain one batch and replay the other side.
    // Bound replays independently of the shared pair-clipping budget.
    for batch in 0..4 {
        if fixed.is_empty() {return fallback;}
        let index = SupportIndex::new(&fixed);
        for tri in coplanar(streamed) {
            if !accumulate_patch(&index,tri,normal,&mut budget,&mut area,&mut moment,&mut emit) {
                return fallback;
            }
        }
        if triangles.peek().is_none() {break;}
        if batch==3 {return fallback;}
        fixed.clear();
        fixed.extend(triangles.by_ref().take(4096));
    }
    if area<=1e-12 {return fallback;}
    summaries::Face{point:add3(point,scale3(moment,area.recip())),area,..fallback}
}

fn accumulate_patch(index: &SupportIndex<'_>, tri: [V;3], normal: V,
    budget: &mut usize, area: &mut f64, moment: &mut V, emit: &mut impl FnMut(V)) -> bool {
    let fixed = index.triangles;
    for i in index.candidates(&tri,fixed.len()) {
        if *budget==0 {return false;}
        *budget-=1;
        let clipper = &fixed[i];
        let mut poly=[[0.;3];10];
        poly[..3].copy_from_slice(&tri);
        let mut count=3;
        for i in 0..3 {
            let a=clipper[i];
            let edge=sub3(clipper[(i+1)%3],a);
            let mut out=cross3(edge,normal);
            let side=dot3(out,sub3(clipper[(i+2)%3],a));
            if side.abs()<1e-14 {count=0;break;}
            if side>0. {out=scale3(out,-1.);}
            count=clip(&mut poly,count,out,dot3(out,a));
            if count<3 {break;}
        }
        for i in 2..count {
            let (a,b,c)=(poly[0],poly[i-1],poly[i]);
            let weight=0.5*dot3(normal,cross3(sub3(b,a),sub3(c,a))).abs();
            if weight>0. { emit(a); emit(b); emit(c); }
            *moment=add3(*moment,scale3(add3(a,add3(b,c)),weight/3.));
            *area+=weight;
        }
    }
    true
}

// A convex sweep gives one witness, which need not be near the center
// of a broad contact. Integrate the clipped coplanar triangles in face-local
// coordinates so seams and arbitrary triangle diagonals don't add torque.
pub(super) fn mesh_face(
    part: &geometry::PosedPrimitive,
    mesh: &geometry::FixedGeometry,
    point: V,
    normal: V,
) -> summaries::Face {
    mesh_patch(part,mesh,point,normal,None, |_| {})
}

// For balance we need the angular extent of the clipped patch as seen
// from the projected mass center. Its extreme rays meet a triangle edge
// endpoint, a rim crossing, or a tangent point on the circular arc.
fn cap_support_points(tri: [V;3], n: V, radius: f64, pivot: V, mut emit: impl FnMut(V)) {
    let r2 = radius * radius;
    let inside = |p: V| {
        (0..3).all(|i| {
            let a = tri[i];
            let edge = sub3(tri[(i+1)%3],a);
            let side = cross3(n,edge);
            dot3(side,sub3(p,a))*dot3(side,sub3(tri[(i+2)%3],a)) >= 0.
        })
    };
    for i in 0..3 {
        let a = tri[i];
        if dot3(a,a) <= r2 { emit(a); }
        let edge = sub3(tri[(i+1)%3],a);
        let len2 = dot3(edge,edge);
        if len2 <= 1e-24 { continue; }
        let t = -dot3(a,edge)/len2;
        let nearest = add3(a,scale3(edge,t));
        let slack = r2-dot3(nearest,nearest);
        if slack < 0. { continue; }
        let span = (slack/len2).sqrt();
        for u in [t-span,t+span] {
            if (0.0..=1.0).contains(&u) { emit(add3(a,scale3(edge,u))); }
        }
    }
    let radial = sub3(pivot,scale3(n,dot3(n,pivot)));
    let d2 = dot3(radial,radial);
    if d2 > r2 {
        let base = scale3(radial,r2/d2);
        let tangent = scale3(cross3(n,radial),radius*(d2-r2).sqrt()/d2);
        for p in [add3(base,tangent),sub3(base,tangent)] {
            if inside(p) { emit(p); }
        }
    } else {
        // Include the nearest arc and its transverse extrema, even
        // when the entire disc is contained in one large triangle.
        let x = if d2 > 1e-20 { normalize3(radial) } else {
            normalize3(sub3(tri[1],tri[0]))
        };
        for axis in [x,cross3(n,x)] {
            for s in [-radius,radius] {
                let p = scale3(axis,s);
                if inside(p) { emit(p); }
            }
        }
    }
}

#[test]
fn cap_support_points_include_tangents_and_reject_empty_corners() {
    let n = [0.,1.,0.];
    let full = [[-5.,0.,-5.],[5.,0.,-5.],[0.,0.,5.]];
    let mut points = Vec::new();
    cap_support_points(full,n,1.,[2.,1.,0.],|p| points.push(p));
    assert_eq!(points.len(),2);
    for p in points {
        assert!((p[0]-0.5).abs()<1e-10 && (dot3(p,p)-1.).abs()<1e-10);
    }
    let strip = [[0.8,0.,-2.],[0.8,0.,2.],[3.,0.,0.]];
    for tri in [strip,[strip[1],strip[0],strip[2]]] {
        let mut points = Vec::new();
        cap_support_points(tri,n,1.,[0.;3],|p| points.push(p));
        assert_eq!(points.len(),3);
        assert!(points.iter().all(|p| p[0]>=0.8 && (dot3(*p,*p)-1.).abs()<1e-10));
    }
}

pub(super) fn mesh_patch(
    part: &geometry::PosedPrimitive, mesh: &geometry::FixedGeometry,
    point: V, normal: V, pivot: Option<V>, mut emit: impl FnMut(V),
) -> summaries::Face {
    let fallback = summaries::Face {
        point,
        normal,
        area: 0.,
        length: 0.,
    };
    let half = scale3(part.size, 0.5);
    let extent = std::array::from_fn(|i| {
        (0..3).map(|j| part.rotation[3*i+j].abs()*half[j]).sum::<f64>() + 4e-6*len3(half)
    });
    let region = (sub3(part.position,extent),add3(part.position,extent));
    if let Some((axis, _)) = drum::barrel(part) {
        if dot3(axis, normal).abs() < 4e-6 {
            let mut clip = |n| drum::mesh_side(part, n, support_triangles(mesh, point, n, region), &mut emit);
            if let Some(face) = clip(normal) { return face; }
            // At a tiny cast gap the witness normal can be too noisy to
            // select coplanar hull vertices. Probe from farther outside
            // and accept only the same plane at the original witness.
            let step = half[0].min(half[1]).min(half[2]).min(1.) * 0.01;
            if let Some((n, distance)) = mesh.surface_from(add3(point,scale3(normal,step)), &mut 0) {
                if (distance-step).abs() < 2e-7 && len3(sub3(n,normal)) < 4e-6 {
                    if let Some(face) = clip(n) { return face; }
                }
            }
            return fallback;
        }
    }
    let triangles = support_triangles(mesh, point, normal, region);
    let mut planes = [([0.; 3], 0.); 4];
    let (origin, n, sides) = match part.shape {
        1 | 2 => {
            let pose = BoxPose::from_frame(part.position, part.rotation, half);
            let Some(k) = pose
                .axes
                .iter()
                .position(|&axis| len3(cross3(axis, normal)) < 4e-6)
            else {
                if part.shape == 1 {
                    return poly::mesh_edge(part, normal, triangles).unwrap_or(fallback);
                }
                return fallback;
            };
            if part.shape == 2 && k != 0 {
                return fallback;
            }
            let n = scale3(pose.axes[k], dot3(pose.axes[k], normal).signum());
            for j in 0..2 {
                let i = (k + j + 1) % 3;
                planes[2 * j] = (pose.axes[i], half[i]);
                planes[2 * j + 1] = (scale3(pose.axes[i], -1.), half[i]);
            }
            (sub3(pose.center, scale3(n, half[k])), n, 4)
        }
        3 | 4 => {
            let Some(face) = poly::mesh_planes(part, normal, &mut planes) else {
                return poly::mesh_edge(part, normal, triangles).unwrap_or(fallback);
            };
            face
        }
        _ => return fallback,
    };
    let tolerance = 2e-7 + len3(half) * len3(cross3(n, normal));
    let mut area = 0.;
    let mut sum = [0.; 3];
    for triangle in triangles {
        let local = triangle.map(|v| sub3(v, origin));
        if part.shape == 2 {
            if local.iter().any(|&v| dot3(v, n).abs() > tolerance) { continue; }
            if let Some((center, weight)) =
                poly::disc_patch([0.; 3], half[1].min(half[2]), n, &local)
            {
                if let Some(p) = pivot {
                    cap_support_points(local,n,half[1].min(half[2]),sub3(p,origin),
                        |v| emit(add3(origin,v)));
                }
                sum = add3(sum, scale3(center, weight));
                area += weight;
            }
            continue;
        }
        let mut poly = [[0.; 3]; 10];
        poly[..3].copy_from_slice(&local);
        let mut count = 3;
        for &(axis, limit) in &planes[..sides] {
            count = clip(&mut poly, count, axis, limit);
        }
        // Test coplanarity on the actual footprint. A tiny rotation error at
        // a distant triangle corner can exceed the tolerance outside the box.
        if poly[..count].iter().any(|&v| dot3(v, n).abs() > tolerance) { continue; }
        for i in 2..count {
            let (a, b, c) = (poly[0], poly[i - 1], poly[i]);
            let weight = 0.5 * dot3(n, cross3(sub3(b, a), sub3(c, a))).abs();
            if weight > 0. {
                for v in [a,b,c] { emit(add3(origin,v)); }
            }
            sum = add3(sum, scale3(add3(a, add3(b, c)), weight / 3.));
            area += weight;
        }
    }
    if area <= 1e-12 {
        return fallback;
    }
    summaries::Face {
        point: add3(origin, scale3(sum, 1. / area)),
        normal: n,
        area,
        length: 0.,
    }
}

#[test]
fn support_index_keeps_long_triangles_and_filters_distant_tiles() {
    let mut tris: Vec<_> = (0..64).map(|i| {
        let x = i as f64;
        [[x,0.,0.],[x+0.5,0.,0.],[x,0.,0.5]]
    }).collect();
    tris[30][1][0] = 55.;
    let index = SupportIndex::new(&tris);
    let hits: Vec<_> = index.candidates(&tris[54],tris.len()).collect();
    assert!(hits.contains(&30) && hits.contains(&54));
    assert!(!hits.contains(&0) && !hits.contains(&63));
}

#[test]
fn dense_floor_contact_streams_larger_side_in_either_order() {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for i in 0..=2500 {
        let x = i as f64 / 1250. - 1.;
        vertices.extend([[x,0.,-1.],[x,0.,1.]]);
        let j = 2*i;
        if i>0 { faces.extend([[j-2,j-1,j],[j,j-1,j+1]]); }
    }
    let floor = geometry::FixedGeometry::test_triangles(vertices.clone(),faces.clone());
    faces.reverse();
    let other = geometry::FixedGeometry::test_triangles(vertices,faces);
    let pose = geometry::PosedPrimitive {
        position:[1000.,-200.,300.],
        rotation:[0.64,-0.6,0.48,0.48,0.8,0.36,-0.6,0.,0.8],
        size:[2.;3],shape:1,
    };
    let (tilted,reverse) = (floor.at_pose(&pose),other.at_pose(&pose));
    for dx in [-0.125,0.,0.125] {
        let patch = translated_mesh_pair_face(&floor,&other,[0.;3],[0.,1.,0.],[dx,0.,0.]);
        assert!((patch.area-2.*(2.-dx.abs())).abs()<1e-7,"area {}",patch.area);
        assert!(len3(sub3(patch.point,[dx*0.5,0.,0.]))<1e-7);
        let offset = scale3(col0(&pose.rotation),dx);
        let rotated = translated_mesh_pair_face(&tilted,&reverse,pose.position,
            col1(&pose.rotation),offset);
        assert!((rotated.area-patch.area).abs()<1e-7,"tilted area {}",rotated.area);
        assert!(len3(sub3(rotated.point,add3(pose.position,scale3(offset,0.5))))<1e-7);
        // The local-index path must clip the same patch without materializing
        // the 5,000-triangle moving mesh in the target frame.
        let local = oriented_mesh_patch(&floor,&reverse,pose.position,col1(&pose.rotation),
            add3(pose.position,offset),pose.rotation, |_| {});
        assert!((local.area-rotated.area).abs()<1e-7,"local area {}",local.area);
        assert!(len3(sub3(local.point,rotated.point))<1e-7);
    }
    // More triangles than the floor overall, but only two within the
    // footprint. The first estimate chooses the floor and must retry.
    let mut verts = vec![[-1.,0.,-1.],[-1.,0.,1.],[1.,0.,1.],[1.,0.,-1.]];
    let mut indices = vec![[0,1,2],[0,2,3]];
    for i in 0..5000 {
        let x = 10.+i as f64;
        let j = verts.len();
        verts.extend([[x,0.,0.],[x,0.,1.],[x+0.5,0.,0.]]);
        indices.push([j,j+1,j+2]);
    }
    let sparse = geometry::FixedGeometry::test_triangles(verts,indices);
    let retried = mesh_pair_face(&sparse,&floor,[0.;3],[0.,1.,0.]);
    assert!((retried.area-4.).abs()<1e-7 && len3(retried.point)<1e-7);
    let pad = geometry::FixedGeometry::from_hulls(vec![(0..8).map(|i| [
        if i&1==0 {-1.} else {1.},
        if i&2==0 {0.} else {1.},
        if i&4==0 {-1.} else {1.},
    ]).collect()]);
    let n = [0.,1.,0.];
    let shift = [0.25,-3.,0.];
    let raised = pad.at_pose(&geometry::PosedPrimitive {
        position:[0.,3.,0.],rotation:IDENTITY_ROT,size:[2.;3],shape:1,
    });
    for (a,b,axis,delta,point,center) in [
        (&raised,&floor,n,shift,[0.5,0.,0.],[0.125,0.,0.]),
        (&floor,&raised,scale3(n,-1.),scale3(shift,-1.),[0.25,3.,0.],[-0.125,3.,0.]),
    ] {
        let face = translated_mesh_pair_face(a,b,point,axis,delta);
        assert!((face.area-3.5).abs()<1e-7,"area {}",face.area);
        assert!(len3(sub3(face.point,center))<1e-7,"{:?}",face.point);
        assert_eq!(face.normal,axis);
    }
}

#[test]
fn mesh_patch_ignores_dense_vertical_walls_before_triangle_limit() {
    // The foot's outer bounds span the slot between its two pads.
    // Side walls inside the slot must not crowd out the actual floor.
    let pad = |x:f64| (0..8).map(|i| [
        x + if i&1==0 {-0.5} else {0.5},
        if i&2==0 {0.} else {1.},
        if i&4==0 {-0.5} else {0.5},
    ]).collect::<Vec<_>>();
    let foot = geometry::FixedGeometry::from_hulls(vec![pad(-2.),pad(2.)]);
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for i in 0..=2048 {
        let y = i as f64 / 2048.;
        vertices.extend([[0.,y,-0.5],[0.,y,0.5]]);
        let j = 2*i;
        if i>0 { faces.extend([[j-2,j-1,j],[j,j-1,j+1]]); }
    }
    let j = vertices.len();
    vertices.extend([[-3.,0.,-1.],[-3.,0.,1.],[3.,0.,1.],[3.,0.,-1.]]);
    faces.extend([[j,j+1,j+2],[j,j+2,j+3]]);
    let deck = geometry::FixedGeometry::test_triangles(vertices,faces);
    for (a,b,n) in [(&foot,&deck,[0.,1.,0.]),(&deck,&foot,[0.,-1.,0.])] {
        let face = mesh_pair_face(a,b,[2.,0.,0.],n);
        assert!((face.area-2.).abs()<1e-7,"area {}",face.area);
        assert!(len3(face.point)<1e-7);
    }
}

#[test]
fn small_foot_on_large_platform_keeps_local_contacts_after_translation() {
    let block = |x: f64, y: f64| (0..8).map(|i| [
        x + if i&1==0 {-0.5} else {0.5},
        if i&2==0 {0.} else {y},
        if i&4==0 {-0.5} else {0.5},
    ]).collect::<Vec<_>>();
    let floor = geometry::FixedGeometry::from_hulls((0..2200)
        .map(|i| block(i as f64,-1.)).collect());
    let foot = geometry::FixedGeometry::from_hulls(vec![block(0.,1.)]);
    let n = [0.,1.,0.];
    let shift = [2100.25,0.,0.];
    let face = translated_mesh_pair_face(&foot,&floor,[2100.,0.,0.],n,shift);
    assert!((face.area-1.).abs()<1e-7,"area {}",face.area);
    assert!(len3(sub3(face.point,shift))<1e-7);
    let reverse = translated_mesh_pair_face(&floor,&foot,[0.;3],scale3(n,-1.),scale3(shift,-1.));
    assert!((reverse.area-1.).abs()<1e-7 && len3(reverse.point)<1e-7);
    let part = geometry::PosedPrimitive { position:[2100.25,0.5,0.],
        size:[1.;3],rotation:IDENTITY_ROT,shape:1 };
    let patch = mesh_face(&part,&floor,[2100.,0.,0.],n);
    assert!((patch.area-1.).abs()<1e-7 && len3(sub3(patch.point,shift))<1e-7);
}

#[test]
fn sparse_support_grid_preserves_area_with_duplicate_tiles() {
    let grid = |height: f64, side: usize| {
        let mut parts = Vec::new();
        for i in 0..side*side {
            let x = (i%side) as f64 * 3.;
            let z = (i/side) as f64 * 3.;
            let tile = (0..8).map(|j| [
                x + if j&1==0 {-0.5} else {0.5},
                if j&2==0 {0.} else {height},
                z + if j&4==0 {-0.5} else {0.5},
            ]).collect::<Vec<_>>();
            if i%7==0 { parts.push(tile.clone()); }
            parts.push(tile);
        }
        if height < 0. { parts.reverse(); }
        geometry::FixedGeometry::from_hulls(parts)
    };
    for side in [20,40] {
        let (top,bottom) = (grid(1.,side),grid(-1.,side));
        let n = [0.,1.,0.];
        let tiles = unique_support(&bottom,[0.;3],n,top.translated_bounds([0.;3]))
            .expect("sparse grid exhausted union budget");
        assert_eq!(tiles.len(),2*side*side);
        let index = SupportIndex::new(&tiles);
        let pairs: usize = tiles.iter().map(|t| index.candidates(t,tiles.len()).count()).sum();
        assert_eq!(pairs,4*side*side);
        let center = (side-1) as f64 * 1.5;
        for (a,b,axis) in [(&top,&bottom,n),(&bottom,&top,scale3(n,-1.))] {
            let face = mesh_pair_face(a,b,[0.;3],axis);
            assert!((face.area-(side*side) as f64).abs()<1e-7,"area {}",face.area);
            assert!(len3(sub3(face.point,[center,0.,center]))<1e-7);
        }
    }
}

#[test]
fn overlapping_supports_count_shared_area_once_in_either_order() {
    let rect = |lo:f64, hi:f64, y:f64| (0..8).map(|i| [
        if i&1==0 {lo} else {hi}, if i&2==0 {0.} else {y},
        if i&4==0 {-1.} else {1.},
    ]).collect::<Vec<_>>();
    let feet = geometry::FixedGeometry::from_hulls(vec![
        rect(-3.,1.,1.),rect(-1.,2.,1.),rect(-3.,1.,1.),
    ]);
    let deck = geometry::FixedGeometry::from_hulls(vec![
        rect(-2.,1.,-1.),rect(0.,3.,-1.),
    ]);
    // Union of the feet spans [-3,2], deck spans [-2,3].
    for (shape,expected) in [(1,4.),(2,std::f64::consts::PI)] {
        let part = geometry::PosedPrimitive {
            position:[0.,1.,0.], size:[2.;3], shape,
            rotation:[0.,-1.,0.,1.,0.,0.,0.,0.,1.],
        };
        let face = mesh_face(&part,&deck,[0.;3],[0.,1.,0.]);
        assert!((face.area-expected).abs()<1e-7,"shape {shape}: {}",face.area);
        assert!(len3(face.point)<1e-7);
    }
    for (a,b,n) in [(&feet,&deck,[0.,1.,0.]),(&deck,&feet,[0.,-1.,0.])] {
        let face = mesh_pair_face(a,b,[1.,0.,0.],n);
        assert!((face.area-8.).abs()<1e-8, "area {}",face.area);
        assert!(len3(face.point)<1e-8, "{:?}",face.point);
    }
}

#[test]
fn mesh_pair_clips_partial_feet_without_bridging_the_gap() {
    let rect=|lo:f64,hi:f64,y:f64| (0..8).map(|i|[
        if i&1==0 {lo} else {hi},if i&2==0 {0.} else {y},
        if i&4==0 {-1.} else {1.}
    ]).collect::<Vec<_>>();
    let feet=geometry::FixedGeometry::from_hulls(vec![rect(-4.,-2.,1.),rect(1.,4.,1.)]);
    let deck=geometry::FixedGeometry::from_hulls(vec![rect(-3.,3.,-1.)]);
    // Widths 1 and 2, centered at -2.5 and 2.0. The centroid lies
    // inside the empty gap, but the area must exclude that gap.
    for (a,b,n) in [(&feet,&deck,[0.,1.,0.]),(&deck,&feet,[0.,-1.,0.])] {
        let face=mesh_pair_face(a,b,[2.,0.,0.],n);
        assert!((face.area-6.).abs()<1e-9);
        assert!(len3(sub3(face.point,[0.5,0.,0.]))<1e-9);
    }
    let post=geometry::FixedGeometry::from_hulls(vec![rect(-1.,0.,-1.)]);
    assert_eq!(mesh_pair_face(&feet,&post,[0.;3],[0.,1.,0.]).area,0.);
}

#[test]
fn hull_support_uses_face_boundaries_not_vertex_order() {
    let mut supports = Vec::new();
    for (lo, hi) in [(-5., -3.), (1., 2.)] {
        // Deliberately unordered point clouds, including duplicates,
        // edge points and an interior point on the support plane.
        let mid = (lo + hi) * 0.5;
        supports.push(vec![
            [lo, -2., 0.],
            [hi, 2., 0.],
            [mid, 0., 0.],
            [hi, -2., 0.],
            [lo, 2., 0.],
            [lo, -2., 0.],
            [mid, 2., 0.],
            [mid, 0., -1.],
        ]);
    }
    // A recessed support inside the gap must not contribute.
    supports.push(vec![
        [-3., -2., -0.2],
        [1., -2., -0.2],
        [1., 2., -0.2],
        [-3., 2., -0.2],
        [0., 0., -1.],
    ]);
    let mesh = geometry::FixedGeometry::from_hulls(supports);
    let mut part = geometry::PosedPrimitive {
        position: [0., 0., 1.],
        rotation: IDENTITY_ROT,
        size: [10., 2., 2.],
        shape: 1,
    };
    for shape in [1, 2] {
        part.shape = shape;
        let face = mesh_face(&part, &mesh, [-4., 0., 0.], [0., 0., 1.]);
        assert!((face.area - if shape == 1 { 6. } else { 0. }).abs() < 1e-9);
        assert!((face.length - if shape == 2 { 3. } else { 0. }).abs() < 1e-9);
        assert!(len3(sub3(face.point, [-6.5 / 3., 0., 0.])) < 1e-9);
    }
}

fn clipped_face(reference: &BoxPose, k: usize, incident: &BoxPose, outward: V, margin: f64) -> (V, [V; 10], usize) {
    let origin = add3(reference.center, scale3(outward, reference.half[k]));
    let facing = |i: usize| dot3(incident.axes[i], outward).abs();
    let mut j = 0;
    for i in 1..3 {
        if facing(i) > facing(j) {
            j = i;
        }
    }
    let axis = incident.axes[j];
    let center = sub3(
        sub3(incident.center, origin),
        scale3(axis, incident.half[j].copysign(dot3(axis, outward))),
    );
    let side = |i: usize| scale3(incident.axes[i], incident.half[i]);
    let u = side((j + 1) % 3);
    let v = side((j + 2) % 3);
    let mut poly = [[0.; 3]; 10];
    poly[..4].copy_from_slice(&[
        add3(add3(center, u), v),
        add3(sub3(center, u), v),
        sub3(sub3(center, u), v),
        sub3(add3(center, u), v),
    ]);
    let mut count = 4;
    for i in 0..3 {
        if i == k {
            continue;
        }
        for sign in [-1., 1.] {
            count = clip(
                &mut poly,
                count,
                scale3(reference.axes[i], sign),
                reference.half[i],
            );
        }
    }
    // Nearly parallel faces can differ by a few microradians after an
    // f32 world-space CFrame round trip. Include the full face thickness
    // from that tilt rather than selecting a single corner at first touch.
    let tilt = len3(cross3(axis, outward));
    let tolerance = if tilt < 4e-6 {
        margin + 2. * tilt * (len3(u) + len3(v))
    } else {
        margin
    };
    count = clip(&mut poly, count, outward, tolerance);
    (origin, poly, count)
}

pub(super) fn face_points(
    center: V, normal: V, member: &geometry::PosedPrimitive,
    tile: &geometry::PosedPrimitive, mut visit: impl FnMut(V),
) -> bool {
    let floor = BoxPose::from_frame(tile.position, tile.rotation, scale3(tile.size, 0.5));
    if !floor.axes.iter().any(|a| dot3(*a, normal).abs() > 1. - 1e-12) { return false; }
    let base = BoxPose::from_frame(member.position, member.rotation, scale3(member.size, 0.5));
    let Some(k) = base.axes.iter().position(|a| dot3(*a, normal).abs() > 1. - 1e-12) else { return false };
    // Use the actual face normal so the clipping tolerance accounts
    // for float roundoff in quarter-turn CFrames on either part.
    let outward = scale3(base.axes[k], -dot3(base.axes[k], normal).signum());
    // These contacts already passed the sweep. Match its coplanar tie
    // tolerance so float rounding cannot discard an accepted panel.
    let (origin, poly, count) = clipped_face(&base, k, &floor, outward, 2e-6);
    if count < 3 { return false; }
    let offset = sub3(origin, center);
    for &p in &poly[..count] {
        visit(add3(p, offset));
    }
    true
}

fn patch(reference: &BoxPose, k: usize, incident: &BoxPose, outward: V, depth: f64) -> (V, f64) {
    let (origin, poly, count) = clipped_face(reference, k, incident, outward, 1e-7);
    let mut area = 0.;
    let mut sum = [0.; 3];
    for i in 2..count {
        let (a, b, c) = (poly[0], poly[i - 1], poly[i]);
        let weight = 0.5 * dot3(outward, cross3(sub3(b, a), sub3(c, a))).abs();
        sum = add3(sum, scale3(add3(a, add3(b, c)), weight / 3.));
        area += weight;
    }
    let p = if area > 1e-12 {
        scale3(sum, 1. / area)
    } else {
        poly[0]
    };
    let mid = sub3(p, scale3(outward, dot3(p, outward) + depth * 0.5));
    (add3(origin, mid), area)
}

fn edges(a: &BoxPose, b: &BoxPose, i: usize, j: usize, n: V) -> V {
    let p = a.edge(i, scale3(n, -1.));
    let q = b.edge(j, n);
    let (u, v) = (a.axes[i], b.axes[j]);
    let delta = sub3(q, p);
    let c = dot3(u, v);
    let x = dot3(delta, u);
    let y = dot3(delta, v);
    let s = ((x - c * y) / (1. - c * c)).clamp(-a.half[i], a.half[i]);
    let t = (c * s - y).clamp(-b.half[j], b.half[j]);
    let s = (x + c * t).clamp(-a.half[i], a.half[i]);
    scale3(add3(add3(p, scale3(u, s)), add3(q, scale3(v, t))), 0.5)
}

fn axis(a: &BoxPose, b: &BoxPose, k: usize) -> Option<V> {
    match k {
        0..=2 => Some(a.axes[k]),
        3..=5 => Some(b.axes[k - 3]),
        _ => {
            let v = cross3(a.axes[(k - 6) / 3], b.axes[k % 3]);
            let len = len3(v);
            (len >= 1e-7).then(|| scale3(v, 1. / len))
        }
    }
}

// Intersection of the time intervals in which each projected pair overlaps.
// Orientations are held at the substep pose, as in the fixed geometry sweep.
pub(super) fn impact(
    left: &SimulatedAssembly,
    right: &SimulatedAssembly,
    limit: f64,
) -> Option<f64> {
    let a = BoxPose::new(left);
    let b = BoxPose::new(right);
    let velocity = sub3(left.lin_vel, right.lin_vel);
    let enter = entry(&a, &b, velocity, limit)?;
    if enter < -1e-10 || enter > limit {
        return None;
    }
    if enter <= 1e-10 {
        let (face, _) = contact(left, right)?;
        let at = |body: &SimulatedAssembly| {
            add3(
                body.lin_vel,
                cross3(body.ang_vel, sub3(face.point, body.pos)),
            )
        };
        if dot3(sub3(at(left), at(right)), face.normal) >= -1e-8 {
            return None;
        }
    }
    Some(enter.max(0.))
}

pub(super) fn fixed(
    body: &geometry::PosedPrimitive,
    target: &geometry::PosedPrimitive,
    dir: V,
    limit: f64,
) -> Option<(f64, summaries::Face, f64)> {
    let mut a = BoxPose::from_frame(body.position, body.rotation, scale3(body.size, 0.5));
    let b = BoxPose::from_frame(target.position, target.rotation, scale3(target.size, 0.5));
    let travel = entry(&a, &b, dir, limit + 1e-7)?.max(0.);
    a.center = add3(a.center, scale3(dir, travel));
    let (mut face, depth) = oriented_contact(a, b)?;
    if dot3(face.normal, dir) >= -1e-8 || depth > 0.35 {
        return None;
    }
    face.point = add3(face.point, scale3(face.normal, depth * 0.5));
    Some((travel, face, depth.max(0.)))
}

fn entry(a: &BoxPose, b: &BoxPose, velocity: V, limit: f64) -> Option<f64> {
    let delta = sub3(a.center, b.center);
    let mut enter = f64::NEG_INFINITY;
    let mut exit = limit;
    let count = if a.axes == b.axes { 3 } else { 15 };
    for k in 0..count {
        let Some(n) = axis(a, b, k) else {
            continue;
        };
        let reach = a.radius(n) + b.radius(n);
        let distance = dot3(n, delta);
        let speed = dot3(n, velocity);
        if speed.abs() < 1e-10 {
            if distance.abs() >= reach {
                return None;
            }
            continue;
        }
        let t0 = (-reach - distance) / speed;
        let t1 = (reach - distance) / speed;
        enter = enter.max(t0.min(t1));
        exit = exit.min(t0.max(t1));
        if enter > exit || exit <= 0. {
            return None;
        }
    }
    Some(enter)
}

pub(super) fn contact(
    left: &SimulatedAssembly,
    right: &SimulatedAssembly,
) -> Option<(summaries::Face, f64)> {
    if left.rot == IDENTITY_ROT && right.rot == IDENTITY_ROT {
        let a = left.contact_bounds();
        let b = right.contact_bounds();
        let delta = sub3(left.pos, right.pos);
        let extent = add3(left.step_extents, right.step_extents);
        let penetration = |k: usize| extent[k] - delta[k].abs();
        let mut axis = 0;
        for k in 1..3 {
            if penetration(k) < penetration(axis) {
                axis = k;
            }
        }
        let depth = penetration(axis);
        if depth < -1e-7 {
            return None;
        }
        let sign = delta[axis].signum();
        let mut face = summaries::Face::between(a, b, axis, sign);
        face.point[axis] -= sign * depth * 0.5;
        return Some((face, depth));
    }
    oriented_contact(BoxPose::new(left), BoxPose::new(right))
}

#[test]
fn rotated_box_hull_patch_uses_local_center_and_rejects_missing_corner() {
    let vertices = |offset: f64| (0..8).map(|i| [
        offset + if i & 1 == 0 { -0.5 } else { 0.5 },
        if i & 2 == 0 { -0.5 } else { 0.5 },
        if i & 4 == 0 { -0.5 } else { 0.5 },
    ]).collect::<Vec<_>>();
    let pose = geometry::PosedPrimitive {
        position:[0.,-1.25,0.], rotation:[0.,-1.,0.,1.,0.,0.,0.,0.,1.],
        size:[6.;3], shape:1,
    };
    let target = geometry::FixedGeometry::from_hulls(vec![vertices(0.)]);
    let source = geometry::FixedGeometry::from_hulls(vec![vertices(2.)]);
    let (face,depth) = mesh_boxes(&pose,&source,&target).unwrap();
    assert!((depth-0.25).abs()<1e-8);
    assert!((face.area-1.).abs()<1e-8);
    assert!(len3(sub3(face.point,[0.,0.5,0.]))<1e-8);
    let mut missing = vertices(2.);
    missing[7] = missing[0];
    let partial = geometry::FixedGeometry::from_hulls(vec![missing]);
    assert!(mesh_boxes(&pose,&partial,&target).is_none());
}

// Local mesh vertices can form an exact box even when the instance is
// rotated. Use the actual hull center, not the part pivot or visual size.
pub(super) fn mesh_boxes(
    pose: &geometry::PosedPrimitive,
    source: &geometry::FixedGeometry,
    target: &geometry::FixedGeometry,
) -> Option<(summaries::Face, f64)> {
    let local = source.box_hull()?;
    let fixed = target.box_hull()?;
    let (a,b) = mesh_poses(pose,&local,&fixed);
    separated_patch(a,b)
}

fn mesh_poses(
    pose: &geometry::PosedPrimitive,
    local: &geometry::PosedPrimitive,
    fixed: &geometry::PosedPrimitive,
) -> (BoxPose,BoxPose) {
    let center = add3(pose.position,mul_mat_vec(&pose.rotation,local.position));
    let a = BoxPose::from_frame(center,pose.rotation,scale3(local.size,0.5));
    let b = BoxPose::from_frame(fixed.position,fixed.rotation,scale3(fixed.size,0.5));
    (a,b)
}

pub(super) fn sweep_mesh_boxes(
    pose: &geometry::PosedPrimitive,
    local: &geometry::PosedPrimitive,
    fixed: &geometry::PosedPrimitive,
    dir: V,
    distance: f64,
) -> Option<(f64,summaries::Face,f64)> {
    let (mut a,b) = mesh_poses(pose,local,fixed);
    if let Some((face,depth)) = separated_patch(a,b) {
        return (depth > 1e-7 || dot3(face.normal,dir) < -1e-8)
            .then_some((0.,face,depth.max(0.)));
    }
    if distance <= 0. { return None; }
    let travel = entry(&a,&b,dir,distance+1e-7)?;
    if travel < 0. || travel > distance+1e-7 { return None; }
    a.center = add3(a.center,scale3(dir,travel));
    let (face,_) = oriented_contact(a,b)?;
    (dot3(face.normal,dir) < -1e-8).then_some((travel,face,0.))
}

fn separated_patch(mut a: BoxPose,b: BoxPose) -> Option<(summaries::Face,f64)> {
    let (face,depth) = oriented_contact(a,b)?;
    // Measure the patch after separation: clipping the penetrating
    // pose can give a broad face where only an edge will remain.
    a.center = add3(a.center,scale3(face.normal,depth));
    let (corrected,_) = oriented_contact(a,b)?;
    Some((corrected,depth))
}

fn oriented_contact(a: BoxPose, b: BoxPose) -> Option<(summaries::Face, f64)> {
    let delta = sub3(a.center, b.center);
    let mut depth = f64::INFINITY;
    let mut n = [0.; 3];
    let mut feature = 0;
    for k in 0..15 {
        let Some(axis) = axis(&a, &b, k) else {
            continue;
        };
        let distance = dot3(axis, delta);
        let overlap = a.radius(axis) + b.radius(axis) - distance.abs();
        if overlap < -1e-7 {
            return None;
        }
        // Prefer faces when a nearly parallel edge axis gives the same depth.
        if overlap + 1e-8 < depth {
            depth = overlap;
            feature = k;
            n = scale3(axis, distance.signum());
        }
    }
    let (point, area) = match feature {
        0..=2 => patch(&a, feature, &b, scale3(n, -1.), depth),
        3..=5 => patch(&b, feature - 3, &a, n, depth),
        _ => (edges(&a, &b, (feature - 6) / 3, feature % 3, n), 0.),
    };
    Some((
        summaries::Face {
            length: 0.,
            point,
            normal: n,
            area,
        },
        depth,
    ))
}
