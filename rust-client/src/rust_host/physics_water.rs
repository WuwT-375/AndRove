//! Local water response for rigid assemblies. Map clipping and sensing
//! share the same snapshot and sparse sampler. No extra storage per dry body.
use super::*;
use geometry::terrain_voxels::water;

#[path = "physics_water_wedge.rs"]
mod wedge;

pub(crate) const SWIM_SPEED: f64 = 0.875;
const LINEAR_DRAG: f64 = 10.;

fn extents(shape: u8, rot: &[f64; 9], half: [f64; 3]) -> [f64; 3] {
    match shape {
        0 => half,
        5 => std::array::from_fn(|i| capsule_support(half, [rot[3*i],rot[3*i+1],rot[3*i+2]])),
        // Spin about the cylinder's local X axis cannot change its rim.
        2 => std::array::from_fn(|i| {
            let axis = rot[3 * i];
            // In f32 a nearly vertical axis can round to 1 while its
            // transverse components still describe a significant rim.
            // Use only the axle, never the spinning radial basis.
            let radial = if axis.abs() > 0.9999 {
                let a = rot[3*((i+1)%3)];
                let b = rot[3*((i+2)%3)];
                // Match the cardinal-axis classification in sample_part:
                // quarter-turn noise must not cross a voxel boundary.
                if a.abs().max(b.abs()) < 1e-7 && (axis.abs()-1.).abs() < 1e-12 {
                    0.
                } else { a.hypot(b) }
            } else { (1. - axis * axis).sqrt() };
            half[0] * axis.abs() + half[1] * radial
        }),
        _ => world_extents(rot, half),
    }
}

pub(super) fn immersion(
    ctx: &world::WorldRef,
    terrain: &str,
    id: &str,
    shape: u8,
    pos: [f64; 3],
    rot: &[f64; 9],
    half: [f64; 3],
    sensor: bool,
) -> water::Immersion {
    sample_part(ctx, terrain, id, shape, pos, rot, half, sensor, None)
}

pub(super) struct MeshSpin {
    world: [f64; 3],
    omega: [f64; 3],
    load: Option<[f64; 3]>,
}

fn sample_part(
    ctx: &world::WorldRef, terrain: &str, id: &str, shape: u8,
    pos: [f64; 3], rot: &[f64; 9], half: [f64; 3], sensor: bool,
    spin: Option<&mut MeshSpin>,
) -> water::Immersion {
    let half = geometry::collision_half(half, shape.into());
    // A Luau quarter turn can retain a tiny cosine after conversion to
    // f32. Snap only cardinal frames, before computing either bounds or
    // clipping planes, so a voxel face coincides in both calculations.
    let cardinal;
    let rot = if matches!(shape, 1 | 3 | 4 | 5)
        && rot.iter().all(|v| (v - v.round()).abs() < 1e-7)
        && rot.iter().any(|v| *v != v.round())
    {
        cardinal = rot.map(f64::round);
        &cardinal
    } else { rot };
    let ext = extents(shape, rot, half);
    let bounds = Aabb3::from_center_extents(pos, ext);
    let sphere = shape == 0;
    let cylinder_axis = if shape == 2 {
        (0..3).find(|&i| (rot[3*i].abs() - 1.).abs() < 1e-12
            && (0..3).all(|j| j == i || rot[3*j].abs() < 1e-7))
    } else { None };
    let oriented = ((shape == 2 && cylinder_axis.is_none()) || matches!(shape, 3 | 4 | 5) || (shape == 1
        && rot.iter().any(|v| v.abs() > 1e-7 && v.abs() < 1.-1e-7)
        && !geometry::assembly_inertia::is_mesh(ctx, id))).then_some((pos, *rot, half, shape));
    let mesh = (shape == 1 && oriented.is_none() && geometry::assembly_inertia::is_mesh(ctx, id))
        .then_some((id, pos, *rot, half));
    let cut = |normal,height| shore_cut(shape,rot,half,pos,ext[1],sensor,normal,height);
    let mut wet = water::sample_bounds(ctx, terrain, bounds.min, bounds.max, sensor,
        sphere.then_some((pos, half[0])), cylinder_axis, oriented, mesh,
        spin.as_ref().map(|s| s.world),
        (mesh.is_none() && matches!(shape,1..=5)).then_some(&cut));
    if sensor || wet.fraction <= 0. || sphere || wet.shape_clipped { return wet; }
    if wet.fraction >= 1. || flat_surface(&wet, pos, ext[1]) {
        plane_cut(ctx, id, shape, &mut wet, pos, rot, half, ext[1], spin);
        return wet;
    }
    // A slab against any bounding face has the extremal first moment
    // along its normal. Transform just that axis to the waterline solver's Y.
    for axis in [0, 2, 1] {
        let offset = wet.center[axis] - pos[axis];
        let distance = ext[axis] * (1. - wet.fraction);
        if (offset.abs() - distance).abs() > ext[axis] * 1e-8 { continue; }
        let sign = -offset.signum();
        let mut basis = *rot;
        for j in 0..3 {
            basis.swap(3 + j, 3 * axis + j);
            basis[3 + j] *= sign;
        }
        let mut origin = pos;
        origin.swap(axis, 1);
        origin[1] *= sign;
        wet.center.swap(axis, 1);
        wet.center[1] *= sign;
        plane_cut(ctx, id, shape, &mut wet, origin, &basis, half, ext[axis], spin);
        wet.center[1] *= sign;
        wet.center.swap(axis, 1);
        // Sliding vertically along a bank doesn't change the displaced volume.
        // A lower water boundary has no positive restoring stiffness either.
        wet.gradient = 0.;
        break;
    }
    wet
}

// Support distance in an arbitrary world direction. Wedges don't reach
// every corner of the bounding box, even when the frame is cardinal.
fn support(shape: u8, rot: &[f64;9], half: [f64;3], dir: [f64;3]) -> f64 {
    let local = mul_mat_vec(&transpose_mat(rot),dir);
    let [x,y,z] = std::array::from_fn(|i| local[i]*half[i]);
    match shape {
        2 => x.abs()+y.hypot(z),
        3 => x.abs()+(z.abs()-y).max(y+z),
        4 => (x.abs()+z.abs()-y).max(x+y-z),
        5 => capsule_support(half,local),
        _ => x.abs()+y.abs()+z.abs(),
    }
}

pub(crate) fn owned_shore_cut(shape:u8, rot:&[f64;9], half:[f64;3], pos:[f64;3],
    normal:[f64;3], height:f64, omega:Option<[f64;3]>) -> water::Immersion {
    let mut wet = if shape == 0 {
        let r=half[0];
        let f=(0.5+0.5*height/r).clamp(0.,1.);
        water::Immersion {
            fraction:f*f*(3.-2.*f),
            center:sub3(pos,scale3(normal,3.*r*(1.-f).powi(2)/(3.-2.*f))),
            gradient:3.*f*(1.-f)*normal[1].max(0.)/r,
            ..Default::default()
        }
    } else {
        shore_cut(shape,rot,half,pos,0.,false,normal,height)
    };
    if let Some(w)=omega.filter(|_|wet.fraction>0.) {
        let local=mul_mat_vec(&transpose_mat(rot),w);
        wet.spin_load=Some(mul_mat_vec(rot,wet_spin(shape,half,rot,pos,&wet,local)));
    }
    wet
}

fn shore_cut(shape: u8, rot: &[f64;9], half: [f64;3], pos: [f64;3], top: f64,
    sensor: bool, normal: [f64;3], height: f64) -> water::Immersion {
    let helper = if normal[2].abs() < 0.9 { [0.,0.,1.] } else { [1.,0.,0.] };
    let x = normalize3(cross3(normal,helper));
    let z = cross3(x,normal);
    let frame = [x[0],x[1],x[2],normal[0],normal[1],normal[2],z[0],z[1],z[2]];
    let basis = mul_mat(&frame,rot);
    let extent = extents(shape,&basis,half)[1];
    let mut wet = water::Immersion { shape_clipped:true, ..Default::default() };
    if extent <= 0. { return wet; }
    let depth = height+support(shape,rot,half,scale3(normal,-1.));
    wet.touches = depth >= -1e-7;
    if depth <= 0. { return wet; }
    let full = height >= support(shape,rot,half,normal);
    if sensor && full {
        let rim = support(shape,rot,half,[normal[0],0.,normal[2]]);
        wet.submerged = height >= rim+top*normal[1]
            +geometry::terrain_voxels::CELL_SIZE*normal[1].max(0.);
    }
    // Start with a level slab. The existing cap solvers replace it with
    // the actual primitive and retain the local plane for angular drag.
    wet.fraction = if full { 1. } else { (0.5+0.5*height/extent).clamp(0.,1.) };
    wet.center = [0.,-extent*(1.-wet.fraction),0.];
    if !full { wet.gradient = 0.5/extent; }
    match shape {
        1 if !full => box_cap(&mut wet,[0.;3],&basis,half,extent),
        2 if !full => cylinder_cap(&mut wet,[0.;3],&basis,half,extent),
        3 | 4 => wedge::apply(&mut wet,shape,[0.;3],&basis,half,extent),
        5 if !full => capsule_cap(&mut wet,[0.;3],&basis,half,height),
        _ => {}
    }
    wet.center = add3(pos,mul_mat_vec(&transpose_mat(&frame),wet.center));
    wet.gradient *= normal[1].max(0.);
    wet
}

fn plane_cut(
    ctx: &world::WorldRef, id: &str, shape: u8, wet: &mut water::Immersion,
    pos: [f64; 3], rot: &[f64; 9], half: [f64; 3], extent: f64,
    spin: Option<&mut MeshSpin>,
) {
    if shape == 1 && geometry::assembly_inertia::is_mesh(ctx, id)
        && wedge::mesh(ctx, id, wet, pos, rot, half, extent, spin).is_some() {
        return;
    }
    if matches!(shape, 3 | 4) {
        wedge::apply(wet, shape, pos, rot, half, extent);
    } else if wet.fraction < 1. {
        if shape == 1 {
            box_cap(wet, pos, rot, half, extent);
        } else if shape == 2 {
            cylinder_cap(wet, pos, rot, half, extent);
        } else if shape == 5 {
            capsule_cap(wet, pos, rot, half, (2.*wet.fraction-1.)*extent);
        }
    }
}

// At a flat waterline the wet box occupies exactly its lowest f layers.
// This is the minimum possible vertical centroid for that volume, so the
// check excludes shorelines, holes and separated layers.
fn flat_surface(wet: &water::Immersion, pos: [f64; 3], extent: f64) -> bool {
    let f = wet.fraction;
    let expected = pos[1] - extent * (1. - f);
    f > 0. && f < 1. && extent > 0. && (wet.center[1] - expected).abs() <= extent * 1e-8
}

// Measure a box from its lowest corner. In unit local coordinates the
// submerged part satisfies sum(span[i]*u[i]) <= depth. Subtract the bits
// of that simplex past each upper face, adding back pairwise overlaps.
// Reflect a more-than-half-full box to avoid subtracting large volumes.
fn box_cap(
    wet: &mut water::Immersion,
    pos: [f64; 3],
    rot: &[f64; 9],
    half: [f64; 3],
    extent: f64,
) {
    let mut span = [0.; 3];
    let mut mask = 0usize;
    for i in 0..3 {
        let length = 2. * half[i] * rot[3 + i].abs();
        // A tiny projection can still span the entire wet tip. The
        // shortest-edge integral below handles zero width explicitly.
        if length > 0. {
            span[i] = length;
            mask |= 1 << i;
        }
    }
    let n = mask.count_ones();
    if n < 2 { return; } // A level box already has the correct sample.
    let reflect = wet.fraction > 0.5;
    let depth = 2. * extent * wet.fraction.min(1. - wet.fraction);
    if depth <= 0. { return; }
    wet.clip_plane = Some(([rot[3], rot[4], rot[5]], (2. * wet.fraction - 1.) * extent));
    let mut volume = 0.;
    let mut slope = 0.;
    let mut moment = [0.; 3];
    let longest = if span[0] >= span[1].max(span[2]) { 0 }
        else if span[1] >= span[2] { 1 } else { 2 };
    let axis = span[longest];
    let across = span[(longest + 1) % 3] + span[(longest + 2) % 3];
    if depth >= across {
        // The plane intersects every column parallel to the longest
        // projected edge. Integrate their linear fill directly: this
        // stays well conditioned even for nearly level planks.
        volume = (depth - 0.5 * across) / axis;
        slope = 1. / axis;
        moment[longest] = volume * (volume - 1.) / 2.;
        for i in 0..3 {
            if i != longest {
                let ratio = span[i] / axis;
                moment[i] = -ratio / 12.;
                moment[longest] += ratio * ratio / 24.;
            }
        }
    } else {
        // Integrate along the shortest edge before differencing corners.
        // Otherwise two nearly coincident tetrahedra lose precision twice
        // in that edge's moment, creating spurious torque near zero tilt.
        let short = if span[0] <= span[1].min(span[2]) { 0 }
            else if span[1] <= span[2] { 1 } else { 2 };
        let d = span[short];
        let norm = 0.5 / (span[(short + 1) % 3] * span[(short + 2) % 3]);
        let faces = mask & !(1 << short);
        let mut corner = faces;
        loop {
            let mut h = depth;
            for i in 0..3 {
                if corner & (1 << i) != 0 { h -= span[i]; }
            }
            if h > 0. {
                let sign = if corner.count_ones() % 2 == 0 { 1. } else { -1. };
                let width = if h >= d { 1. } else { h / d };
                let mid = h - 0.5 * width * d;
                let variance = (width * d).powi(2) / 12.;
                let weight = sign * norm * width;
                let v = weight * (mid * mid + variance);
                volume += v;
                slope += 2. * weight * mid;
                moment[short] += (width - 1.) * 0.5 * v - weight * mid * d * width * width / 6.;
                for i in 0..3 {
                    if i == short { continue; }
                    let base = if corner & (1 << i) == 0 { -0.5 } else { 0.5 };
                    moment[i] += base * v + weight * mid * (mid * mid + 3. * variance) / (3. * span[i]);
                }
            }
            if corner == 0 { break; }
            corner = (corner - 1) & faces;
        }
    }
    // Reflection flips the missing cap's moment, then subtracting it
    // flips it back. Only the volume changes.
    wet.fraction = if reflect { 1. - volume } else { volume };
    wet.gradient = slope.max(0.);
    if wet.fraction > 0. {
        let local = std::array::from_fn(|i| {
            2. * half[i] * rot[3 + i].signum() * moment[i] / wet.fraction
        });
        wet.center = add3(pos, mul_mat_vec(rot, local));
    }
}

// Area, first and second moments below t on a unit disk, divided by pi.
fn disk(t: f64) -> [f64; 3] {
    use std::f64::consts::FRAC_1_PI;
    if t <= -1. { return [0.; 3]; }
    if t >= 1. { return [1., 0., 0.25]; }
    let chord = ((1. - t) * (1. + t)).sqrt();
    // Near the lower rim the circular segment is O(chord³) but the
    // terms in the usual difference are both O(chord).
    let area = if t < -0.9999 {
        let u = chord * chord;
        chord * u * (2./3. + u * (1./5. + u * (3./28. + u * 5./72.))) * FRAC_1_PI
    } else {
        ((-t).acos() + t * chord) * FRAC_1_PI
    };
    let first = -(2. / 3.) * chord.powi(3) * FRAC_1_PI;
    [area, first, (area + 3. * t * first) * 0.25]
}

const DISK_GAUSS: [(f64,f64);6] = [
    (0.125233408511469, 0.249147045813403),
    (0.367831498998180, 0.233492536538355),
    (0.587317954286617, 0.203167426723066),
    (0.769902674194305, 0.160078328543346),
    (0.904117256370475, 0.106939325995318),
    (0.981560634246719, 0.047175336386512),
];

// Normalized axial/radial first and second moments, volume and its
// derivative with respect to water height. The fully wet strip is analytic.
fn cylinder_strip(a: f64, b: f64, height: f64) -> [f64; 7] {
    let low = ((height - a) / b).clamp(-1., 1.);
    let high = ((height + a) / b).clamp(-1., 1.);
    let full = disk(low);
    let mut sums = [0., full[1], full[0] / 3., 0., full[2], full[0], 0.];
    // On the partially wet strip use t=sin(theta) to remove the
    // square-root singularities at the rim. Gauss pairs avoid the
    // cancellation of large polynomial terms for near-horizontal axes.
    let mid = (low.asin() + high.asin()) * 0.5;
    let span = (high.asin() - low.asin()) * 0.5;
    for (node, weight) in DISK_GAUSS {
        for angle in [mid - span * node, mid + span * node] {
            let (t, chord) = angle.sin_cos();
            let q = (0.5 + (height - b*t) / (2.*a)).clamp(0., 1.);
            let strip = 2. * span * weight * chord * chord / std::f64::consts::PI;
            let w = strip * q;
            sums[5] += w;
            sums[6] += strip / (2. * a);
            let x = q - 1.;
            sums[0] += w*x;
            sums[1] += w*t;
            sums[2] += w*(x*x + q*q/3.);
            sums[3] += w*x*t;
            sums[4] += w*t*t;
        }
    }
    sums
}

fn capsule_support(h:[f64;3], n:[f64;3]) -> f64 {
    let (r,s) = geometry::part_mass_properties::capsule_dimensions(scale3(h,2.));
    s*n[1].abs() + len3([h[0]*n[0],r*n[1],h[2]*n[2]])
}

fn capsule_cap(wet:&mut water::Immersion, pos:[f64;3], rot:&[f64;9], half:[f64;3], height:f64) {
    let n = [rot[3],rot[4],rot[5]];
    let cut = capsule_slice(half,n,height,None);
    wet.fraction = cut.fraction;
    wet.gradient = cut.gradient;
    wet.center = add3(pos,mul_mat_vec(rot,cut.center));
    wet.clip_plane = Some((n,height));
}

// Slice the elliptical barrel and both end caps perpendicular to local Y.
// Work in unit disk coordinates; the common pi*half.x*half.z cancels.
fn capsule_slice(h:[f64;3], n:[f64;3], height:f64, omega:Option<[f64;3]>) -> water::Immersion {
    let (r,s) = geometry::part_mass_properties::capsule_dimensions(scale3(h,2.));
    let total = 2.*s + 4.*r/3.;
    let (a,b) = (n[1],(h[0]*n[0]).hypot(h[2]*n[2]));
    let (u,v) = if b>0. { (h[0]*n[0]/b,h[2]*n[2]/b) } else { (1.,0.) };
    let radial = [u*h[0],0.,v*h[2]];
    let across = [-v*h[0],0.,u*h[2]];
    let mut volume = 0.;
    let mut slope = 0.;
    let mut moment = [0.;3];
    let mut load = [0.;3];
    let radius2 = |y:f64| (1.-((y.abs()-s).max(0.)/r).powi(2)).max(0.);
    // Split at every transition from dry to partially or completely wet.
    // On each cap solve (height-a*y)^2 = b^2*(1-((y-end)/r)^2).
    let mut cuts = [-h[1],-s,s,h[1],0.,0.,0.,0.,0.,0.];
    let mut count = 4;
    if a != 0. {
        for y in [(height-b)/a,(height+b)/a] {
            if y.abs()<s { cuts[count]=y; count+=1; }
        }
    }
    let d = (a*r).powi(2)+b*b;
    for sign in [-1.,1.] {
        let k = height-sign*s*a;
        if k*k>d { continue; }
        let root = b*(d-k*k).sqrt();
        for z in [(k*a*r-root)/d,(k*a*r+root)/d] {
            if sign*z>0. && z.abs()<1. { cuts[count]=sign*s+r*z; count+=1; }
        }
    }
    cuts[..count].sort_unstable_by(f64::total_cmp);
    if b==0. { slope = radius2(height/a)/a.abs(); }
    for pair in cuts[..count].windows(2) {
        let half = (pair[1]-pair[0])*0.5;
        let mid = pair[0]+half;
        if half<=0. || height-a*mid <= -b*radius2(mid).sqrt() { continue; }
        let full = height-a*mid >= b*radius2(mid).sqrt();
        // Full sections are polynomial through degree four. For a clipped
        // section use a cubic change of variable to smooth rim tangencies.
        let nodes:&[(f64,f64)] = if full { &[(0.,4./9.),(0.7745966692414834,5./9.)] }
            else { &DISK_GAUSS };
        for &(node,weight) in nodes {
            let delta = half*if full {node} else {node*(1.5-0.5*node*node)};
            let w = half*weight*if full {1.} else {1.5*(1.-node*node)};
            for y in [mid-delta,mid+delta] {
                let rr = radius2(y);
                let rho = rr.sqrt();
                let t = if full {1.} else {((height-a*y)/(b*rho)).clamp(-1.,1.)};
                let [area,first,second] = disk(t);
                if !full { slope += w*2.*rho*(1.-t*t).sqrt()/(std::f64::consts::PI*b); }
                let mass = w*rr*area;
                let base = [0.,y,0.];
                let offset = scale3(radial,w*rr*rho*first);
                let m = add3(scale3(base,mass),offset);
                volume += mass;
                moment = add3(moment,m);
                if let Some(spin) = omega {
                    let inertia = |x,y| cross3(x,cross3(spin,y));
                    let radial_load = add3(scale3(inertia(radial,radial),second),
                        scale3(inertia(across,across),(area-second)/3.));
                    load = add3(load,add3(scale3(radial_load,w*rr*rr),
                        add3(inertia(base,m),inertia(offset,base))));
                }
            }
        }
    }
    if volume<=0. { return Default::default(); }
    let center = scale3(moment,volume.recip());
    water::Immersion {
        fraction:(volume/total).min(1.),center,gradient:slope/total,
        spin_load:omega.map(|w|sub3(scale3(load,volume.recip()),cross3(center,cross3(w,center)))),
        ..Default::default()
    }
}

#[test]
fn capsule_waterline_volume_gradient_and_spin() {
    let h = [1.,3.,1.];
    let up = [0.,1.,0.];
    let wet = owned_shore_cut(5,&IDENTITY_ROT,h,[0.;3],up,-2.,Some(up));
    assert!((wet.fraction-0.125).abs()<1e-10);
    assert!((wet.gradient-3./16.).abs()<1e-10);
    assert!((wet.center[1]+2.375).abs()<1e-10);
    assert!((wet.spin_load.unwrap()[1]-0.4).abs()<1e-10);
    for h in [h,[2.,3.,1.],[2.,1.,3.]] {
        let spin = [1.,-2.,0.5];
        let full = wet_spin(5,h,&IDENTITY_ROT,[0.;3],&water::Immersion {fraction:1.,..Default::default()},spin);
        for n in [up,[1.,0.,0.],normalize3([1.,-3.,2.])] {
            let half = capsule_slice(h,n,0.,Some(spin));
            assert!((half.fraction-0.5).abs()<1e-8);
            let load = add3(half.spin_load.unwrap(),cross3(half.center,cross3(spin,half.center)));
            assert!(len3(sub3(load,full))<1e-7,"{h:?} {n:?} {load:?} {full:?}");
            let f = |y| capsule_slice(h,n,y,None).fraction;
            let derivative = (f(0.0001)-f(-0.0001))/0.0002;
            assert!((derivative-half.gradient).abs()<1e-6,"{derivative} vs {}",half.gradient);
        }
    }
}

fn cylinder_cap(
    wet: &mut water::Immersion,
    pos: [f64; 3],
    rot: &[f64; 9],
    half: [f64; 3],
    extent: f64,
) {
    let a = half[0] * rot[3].abs();
    let b = extent - a;
    let height = (2. * wet.fraction - 1.) * extent;
    // Use the axle-derived rim projection for both buoyancy and drag.
    // A rounded frame can leave a radial component even when the extent
    // solver has snapped the cylinder to a vertical axis.
    let radial_length = rot[4].hypot(rot[5]);
    let factor = if b > 0. && radial_length > 0. { b / (half[1] * radial_length) } else { 0. };
    let normal = [rot[3], rot[4] * factor, rot[5] * factor];
    wet.clip_plane = Some((normal, height));
    // Coordinates along the uphill axis and the uphill radius. At each
    // radial coordinate t, the wet length fraction is clamp(c - k*t, 0, 1).
    let (fraction, axial, radial, gradient) = if b <= a * 1e-8 {
        let f = wet.fraction;
        (f, -f * (1. - f), 0., 0.5 / extent)
    } else if a <= b * 1e-10 {
        let t = (height / b).clamp(-1., 1.);
        let [area, first, _] = disk(t);
        let slope = 2. * (1. - t * t).sqrt() / (std::f64::consts::PI * b);
        (area, -a * slope / 3., first, slope)
    } else if a < b * 0.01 || height + extent < extent * 0.01 {
        // Near horizontal or barely wet, differencing antiderivatives
        // magnifies roundoff by (b/a)^2 before dividing by the volume.
        let [x, y, _, _, _, volume, slope] = cylinder_strip(a, b, height);
        (volume, x, y, slope)
    } else {
        let lo = disk((height - a) / b);
        let hi = disk((height + a) / b);
        let [m0, m1, m2] = sub3(hi, lo);
        let c = (height + a) / (2. * a);
        let k = b / (2. * a);
        let partial = c * m0 - k * m1;
        let first = c * m1 - k * m2;
        // Integral of q*(q-1) is the axial first moment of the wet length.
        (lo[0] + partial, (c - 1.) * partial - k * first, lo[1] + first, m0 / (2. * a))
    };
    if fraction <= 1e-10 {
        wet.fraction = 0.;
        wet.gradient = 0.;
        return;
    }
    let side = if radial == 0. { 0. } else { radial / b };
    let offset = mul_mat_vec(rot, [
        half[0] * rot[3].signum() * axial,
        half[1].powi(2) * normal[1] * side,
        half[2].powi(2) * normal[2] * side,
    ]);
    wet.fraction = fraction.min(1.);
    wet.gradient = gradient.max(0.);
    wet.center = add3(pos, scale3(offset, 1. / fraction));
}

#[cfg(test)]
#[test]
fn sphere_spin_matches_integrated_disks_at_flat_waterlines() {
    let pos = [7., -2., 4.];
    let rot = [0., -1., 0., 1., 0., 0., 0., 0., 1.];
    let omega = [1., 2., -3.];
    for radius in [0.25, 3.] {
        for fraction in [0.001, 0.1, 0.5, 0.75, 0.99, 1.] {
            let n = 4096;
            let mut mass = 0.;
            let mut first = 0.;
            let mut second = 0.;
            let mut radial = 0.;
            for i in 0..n {
                let y = radius * (2. * fraction * (i as f64 + 0.5) / n as f64 - 1.);
                let area = radius * radius - y * y;
                mass += area;
                first += y * area;
                second += y * y * area;
                radial += area * area / 4.;
            }
            let axial = second / mass - (first / mass).powi(2);
            let side = radial / mass;
            let expected = [2. * side, 2. * (axial + side), -3. * (axial + side)];
            for sign in [-1., 1.] {
                let wet = water::Immersion {
                    center: add3(pos, [0., sign * first / mass, 0.]),
                    fraction: fraction * fraction * (3. - 2. * fraction),
                    ..Default::default()
                };
                let actual = wet_spin(0, [radius, radius * 2., radius], &rot, pos, &wet, omega);
                assert!(len3(sub3(actual, expected)) < radius * radius * 1.0e-6,
                    "height fraction {fraction}: {actual:?} vs {expected:?}");
            }
        }
    }
}

#[cfg(test)]
#[test]
fn thin_plank_first_contact_preserves_cross_slope_lift() {
    let half = [100., 1., 0.25];
    let (s, c) = 0.01_f64.sin_cos();
    for pitch in [-3e-7_f64, 3e-7, 5e-7] {
        let (u, v) = pitch.sin_cos();
        let rot = [c, -s*v, s*u, s, c*v, -c*u, 0., u, v];
        let extent = world_extents(&rot, half)[1];
        for depth in [1e-7, 1e-5, 0.01] {
            let mut wet = water::Immersion { fraction: depth / (2.*extent), ..Default::default() };
            box_cap(&mut wet, [0.; 3], &rot, half, extent);
            // At each local z the two long edges bound a right triangle.
            let mut area = 0.;
            let mut moment = 0.;
            let n = 4096;
            for i in 0..n {
                let z = half[2] * ((2*i+1) as f64 / n as f64 - 1.);
                let h = (depth - rot[5].abs()*half[2] - rot[5]*z).max(0.);
                area += h*h;
                moment += z*h*h;
            }
            let local = mul_mat_vec(&transpose_mat(&rot), wet.center);
            assert!((local[2] - moment/area).abs() < 1e-7,
                "pitch {pitch}, depth {depth}: z={}, expected {}", local[2], moment/area);
            let expected = area / (n as f64 * 8. * s * c * v * half[0] * half[1]);
            assert!((wet.fraction / expected - 1.).abs() < 1e-6);
        }
    }
}

#[cfg(test)]
#[test]
fn box_waterline_matches_integrated_columns() {
    let half = [2., 1., 1.5];
    let omega = [0.7, -1.2, 0.4];
    for (roll, pitch) in [
        (0.5_f64, 0_f64), (-0.47, 0.61), (0.04, -0.03),
        (0.8, 0.00001), (0.8, 0.0000003), (0.0000002, 0.35),
    ] {
        let (s, c) = roll.sin_cos();
        let (u, v) = pitch.sin_cos();
        let rot = [c, -s*v, s*u, s, c*v, -c*u, 0., u, v];
        let extent = world_extents(&rot, half)[1];
        for f in [0.04, 0.22, 0.5, 0.68, 0.93] {
            let mut wet = water::Immersion { fraction: f, ..Default::default() };
            box_cap(&mut wet, [0.; 3], &rot, half, extent);
            let mut sum = [0.; 3];
            let mut spin = [0.; 3];
            let offset = mul_mat_vec(&transpose_mat(&rot), wet.center);
            let mut volume = 0.;
            let n = 300;
            for i in 0..n {
                let x = ((2*i+1) as f64 / n as f64 - 1.) * half[0];
                for j in 0..n {
                    let z = ((2*j+1) as f64 / n as f64 - 1.) * half[2];
                    let y = ((2.*f - 1.)*extent - x*rot[3] - z*rot[5]) / rot[4];
                    let depth = (0.5 + y*0.5).clamp(0., 1.);
                    volume += depth;
                    sum = add3(sum, scale3([x, depth - 1., z], depth));
                    let r = sub3([x, depth - 1., z], offset);
                    let intrinsic = scale3([omega[0], 0., omega[2]], depth * depth / 3.);
                    spin = add3(spin, scale3(add3(intrinsic, cross3(r, cross3(omega, r))), depth));
                }
            }
            let norm = 1. / (n*n) as f64;
            let reference = mul_mat_vec(&rot, scale3(sum, norm));
            let actual = wet_spin(1, half, &rot, [0.; 3], &wet, omega);
            let spin_error = len3(sub3(scale3(actual, wet.fraction), scale3(spin, norm)));
            assert!(spin_error < 6e-5, "{roll} {pitch} {f}: spin error {spin_error}");
            let error = len3(sub3(scale3(wet.center, wet.fraction), reference));
            assert!((wet.fraction - volume*norm).abs() < 2e-5 && error < 2e-5,
                "{roll} {pitch} {f}: {wet:?} vs {reference:?}, error {error}");
        }
    }
}

#[cfg(test)]
#[test]
fn thin_upright_disk_has_no_spurious_rim_drag_at_quarter_turn() {
    let half = [0.05, 100., 100.];
    let noise = std::f32::consts::FRAC_PI_2.cos() as f64;
    for sign in [-1., 1.] {
        for f in [0.00001, 0.5, 0.99999] {
            let rot = [noise, -sign, 0., sign, noise, 0., 0., 0., 1.];
            let extent = extents(2, &rot, half)[1];
            assert_eq!(extent, half[0]);
            let mut wet = water::Immersion { fraction:f, ..Default::default() };
            cylinder_cap(&mut wet, [0.;3], &rot, half, extent);
            let spin = wet_spin(2, half, &rot, [0.;3], &wet, [1.,0.,0.]);
            assert!((spin[0] - 5000.).abs() < 1e-8 && spin[1].abs() < 1e-8,
                "fraction {f}: {spin:?}");
        }
    }
}

#[cfg(test)]
#[test]
fn rounded_upright_cylinder_keeps_rim_lift_and_drag() {
    let half = [1., 12., 12.];
    for tilt in [0.0001_f64, -0.0001] {
        let (s, c) = tilt.sin_cos();
        let exact = [s, -c, 0., c, s, 0., 0., 0., 1.];
        let rounded = exact.map(|x| x as f32 as f64);
        assert_eq!(rounded[3], 1.);
        let sample = |rot: &[f64; 9]| {
            let extent = extents(2, rot, half)[1];
            let mut wet = water::Immersion {
                fraction: (extent - 1.) / (2. * extent), ..Default::default()
            };
            cylinder_cap(&mut wet, [0.; 3], rot, half, extent);
            let spin = wet_spin(2, half, rot, [0.; 3], &wet, [1., -2., 3.]);
            (wet, spin)
        };
        let (reference, drag) = sample(&exact);
        let (wet, spin) = sample(&rounded);
        assert!(reference.fraction > 0.);
        assert!((wet.fraction / reference.fraction - 1.).abs() < 2e-5);
        assert!(len3(sub3(wet.center, reference.center)) < 1e-4);
        assert!(len3(sub3(spin, drag)) < 0.002);
    }
}

#[cfg(test)]
#[test]
fn shallow_disk_centroid_stays_inside_submerged_segment() {
    for depth in [1e-5, 1e-7, 1e-9, 1e-11] {
        let [area, moment, second] = disk(depth - 1.);
        let center = moment / area;
        assert!((center + 1. - 0.6 * depth).abs() < depth * 0.0002);
        assert!((second / area - center * center).abs() < depth * depth + 1e-15);
    }
}

#[cfg(test)]
#[test]
fn cylinder_spin_matches_independent_disk_slices() {
    let half = [3., 1., 1.];
    let omega = [1., -2., 3.];
    for angle in [0_f64, 0.0001, 0.21, -0.7, 1.3, std::f64::consts::FRAC_PI_2] {
        let (s, c) = angle.sin_cos();
        let rot = [c, -s, 0., s, c, 0., 0., 0., 1.];
        let extent = extents(2, &rot, half)[1];
        for f in [0.03, 0.25, 0.5, 0.83, 0.99] {
            let mut wet = water::Immersion { fraction: f, ..Default::default() };
            cylinder_cap(&mut wet, [0.; 3], &rot, half, extent);
            let center = mul_mat_vec(&transpose_mat(&rot), wet.center);
            let mut expected = [0.; 3];
            let n = 20000;
            for i in 0..n {
                let x = 6. * (i as f64 + 0.5) / n as f64 - 3.;
                let t = (((2. * f - 1.) * extent - x * s) / c).clamp(-1., 1.);
                let [area, first, second] = disk(t);
                let xx = (x - center[0]).powi(2) * area;
                let xy = (x - center[0]) * (first - area * center[1]);
                let yy = second - 2. * center[1] * first + area * center[1].powi(2);
                let zz = (area - second) / 3.;
                expected = add3(expected, [
                    (yy+zz)*omega[0] - xy*omega[1],
                    (xx+zz)*omega[1] - xy*omega[0],
                    (xx+yy)*omega[2],
                ]);
            }
            let reference = scale3(expected, 1. / (n as f64 * wet.fraction));
            let actual = wet_spin(2, half, &rot, [0.; 3], &wet, omega);
            assert!(len3(sub3(actual,reference))<1.0e-5,
                "tilt {angle}, fill {f}: {actual:?} vs {reference:?}");
        }
    }
}

#[cfg(test)]
#[test]
fn shallow_cylinder_lift_stays_centered_across_small_tilts() {
    let half = [3., 1., 1.];
    for tilt in [1.01e-5_f64, -1.01e-5, 2e-5, 5e-5, 1e-4, 3e-4, 1e-3] {
        let s = tilt / half[0];
        let c = (1. - s*s).sqrt();
        let rot = [c, -s, 0., s, c, 0., 0., 0., 1.];
        let extent = extents(2, &rot, half)[1];
        for f in [0.0001, 0.002, 0.03, 0.16, 0.9] {
            let mut wet = water::Immersion { fraction: f, ..Default::default() };
            cylinder_cap(&mut wet, [0.; 3], &rot, half, extent);
            let height = (2.*f - 1.) * extent;
            let mut volume = 0.;
            let mut moment = 0.;
            let n = 32768;
            for i in 0..n {
                let x = 6. * (i as f64 + 0.5) / n as f64 - 3.;
                let area = disk((height - x*s) / c)[0];
                volume += area;
                moment += x * area;
            }
            let actual = mul_mat_vec(&transpose_mat(&rot), wet.center)[0];
            let expected = moment / volume;
            assert!((actual - expected).abs() < 1e-6,
                "tilt {tilt}, fill {f}: lift at {actual}, expected {expected}");
        }
    }
}

#[cfg(test)]
#[test]
fn tilted_cylinder_matches_independent_axial_slices() {
    for angle in [0_f64, 0.0001, 0.12, -0.7, 1.2, std::f64::consts::FRAC_PI_2] {
        let (s, c) = angle.sin_cos();
        let rot = [c, -s, 0., s, c, 0., 0., 0., 1.];
        let extent = extents(2, &rot, [3., 1., 1.])[1];
        for f in [0.03, 0.25, 0.5, 0.83, 0.99] {
            let mut wet = water::Immersion { fraction: f, ..Default::default() };
            cylinder_cap(&mut wet, [0.; 3], &rot, [3., 1., 1.], extent);
            let mut expected = [0.; 3];
            // Integrate vertical disk segments along the axis rather than
            // clipping the axis at each radial coordinate.
            let n = 20000;
            for i in 0..n {
                let x = 6. * (i as f64 + 0.5) / n as f64 - 3.;
                let t = (((2. * f - 1.) * extent - x * s) / c).clamp(-1., 1.);
                let d = (1. - t * t).sqrt();
                let area = (t.asin() + t * d) / std::f64::consts::PI + 0.5;
                let y = -2. * d.powi(3) / (3. * std::f64::consts::PI);
                expected = add3(expected, [area, c*x*area - s*y, s*x*area + c*y]);
            }
            let actual = scale3([1., wet.center[0], wet.center[1]], wet.fraction);
            let reference = scale3(expected, 1. / n as f64);
            assert!(len3(sub3(actual, reference)) < 1e-6,
                "angle {angle}, fill {f}: {actual:?} vs {reference:?}");
        }
    }
}

/// Under the implicit drag solve, starting from rest even an extremely
/// light object cannot rise faster than gravity / LINEAR_DRAG.
pub(super) fn rise_speed(gravity: f64) -> f64 {
    gravity / LINEAR_DRAG
}

pub(crate) fn deep_enough(state: i32, fraction: f64) -> bool {
    // Hysteresis avoids repeatedly crossing the threshold at the surface.
    fraction
        >= match state {
            3 => 0.75,
            4 => 0.25,
            _ => 0.5,
        }
}

pub(super) struct Water<'a> {
    pub(super) pools: &'a [Arc<str>],
    supports: Vec<usize>,
    resting: [u64; MAX_SIMULATED_ASSEMBLIES.div_ceil(64)],
    extra_resting: Vec<u64>,
    // Read shape and mesh volume only on the first wet substep. A single
    // scratch array spans all bodies and is never stored in the world.
    volumes: Vec<f64>,
}

// Force sensors and both simulation paths must select the same water.
// Submersion probes measure geometry even when it exerts no force.
pub(super) fn exerts_force(ctx: &world::WorldRef, terrain: &str) -> bool {
    water::present(ctx, terrain) && read_bool(ctx, terrain, "CanCollide") != Some(false)
}

pub(super) fn pools<'a>(ctx:&world::WorldRef,ids:&'a [Arc<str>])->std::borrow::Cow<'a,[Arc<str>]> {
    if ids.len()<=1 {
        return std::borrow::Cow::Borrowed(if ids.first().is_some_and(|id|exerts_force(ctx,id)) {ids} else {&[]});
    }
    std::borrow::Cow::Owned(ids.iter().filter(|id|exerts_force(ctx,id)).cloned().collect())
}

pub(super) fn pool_depth(ctx:&world::WorldRef,pools:&[Arc<str>],bounds:Aabb3)->(usize,f64) {
    let mut best=(0,0.);
    let mut count=0;
    for (i,id) in pools.iter().enumerate() {
        let f=water::sample(ctx,id,bounds.min,bounds.max,false).fraction;
        count+=usize::from(f>0.);
        if f>best.1 {best=(i,f);}
        if f>=1. {break;}
    }
    if count>1 && best.1<1. {
        let pos=scale3(add3(bounds.min,bounds.max),0.5);
        let half=scale3(sub3(bounds.max,bounds.min),0.5);
        if let Some(wet)=water::combined_sample(ctx,pools,None,1,pos,&IDENTITY_ROT,half,None,false) {
            best.1=wet.fraction;
        }
    }
    best
}

// Select per member, not per assembly. Duplicate streamed lakes must not
// multiply displacement. Fall back to the deepest sample on budget exhaustion.
pub(super) fn pool_sample(ctx:&world::WorldRef,pools:&[Arc<str>],id:&str,shape:u8,
    pos:[f64;3],rot:&[f64;9],half:[f64;3],mut spin:Option<&mut MeshSpin>)->(usize,water::Immersion) {
    let mut best=(0,water::Immersion::default());
    let mut count=0;
    let mut load=None;
    for (i,t) in pools.iter().enumerate() {
        if let Some(s)=spin.as_mut() {s.load=None;}
        let wet=sample_part(ctx,t,id,shape,pos,rot,half,false,spin.as_deref_mut());
        count+=usize::from(wet.fraction>0.);
        if wet.fraction>best.1.fraction {
            best=(i,wet);
            load=spin.as_ref().and_then(|s|s.load);
            if best.1.fraction>=1. {break;}
        }
    }
    if count>1 && best.1.fraction<1. {
        if let Some(wet)=water::combined_sample(ctx,pools,Some(id),shape,pos,rot,half,
            spin.as_ref().map(|s|s.world),false) {
            best.1=wet;
            load=None;
        }
    }
    if let Some(s)=spin {s.load=load;}
    best
}

impl<'a> Water<'a> {
    pub(super) fn new(pools: &'a [Arc<str>]) -> Option<Self> {
        if pools.is_empty() {return None;}
        Some(Self {
            pools,
            supports: Vec::new(),
            resting: [0; MAX_SIMULATED_ASSEMBLIES.div_ceil(64)],
            extra_resting: Vec::new(),
            volumes: Vec::new(),
        })
    }

    pub(super) fn support(&self, index: usize) -> Option<&str> {
        let word = index / 64;
        let bits = self.resting.get(word).unwrap_or_else(|| &self.extra_resting[word - self.resting.len()]);
        (bits & (1 << (index % 64)) != 0).then(|| self.pools[self.supports.get(index).copied().unwrap_or(0)].as_ref())
    }

    fn mark_resting(&mut self, index: usize, pool:usize) {
        if pool!=0 {
            self.supports.resize(index+1,0);
            self.supports[index]=pool;
        }
        let word = index / 64;
        let inline = self.resting.len();
        let bits = self.resting.get_mut(word).unwrap_or_else(|| &mut self.extra_resting[word - inline]);
        *bits |= 1 << (index % 64);
    }

    pub(super) fn may_wet(&self, ctx: &world::WorldRef, area: Aabb3) -> bool {
        // Don't turn a long flight into a large voxel query. Fall back
        // to ordinary per-step forces for large swept volumes.
        let span = sub3(area.max,area.min);
        span.iter().any(|&d| d > 32.) ||
            self.pools.iter().any(|id|water::sample(ctx,id,area.min,area.max,false).fraction>0.)
    }

    pub(super) fn depth(&self, ctx: &world::WorldRef, pos: [f64; 3], half: [f64; 3]) -> f64 {
        let bounds = Aabb3::from_center_extents(pos, half);
        pool_depth(ctx,self.pools,bounds).1
    }

    pub(super) fn settle(&self, bodies: &mut [SimulatedAssembly]) {
        for (i, body) in bodies.iter_mut().enumerate() {
            if self.support(i).is_some()
                && body.movers.is_empty()
                && dot3(body.lin_vel, body.lin_vel) <= 1.0e-4
                && dot3(body.ang_vel, body.ang_vel) <= 1.0e-4
            {
                body.lin_vel = [0.; 3];
                body.ang_vel = [0.; 3];
            }
        }
    }

    pub(super) fn step(
        &mut self,
        ctx: &world::WorldRef,
        bodies: &mut [SimulatedAssembly],
        gravity: f64,
        h: f64,
    ) {
        let mut i = 0;
        self.resting.fill(0);
        self.supports.clear();
        self.extra_resting.clear();
        self.extra_resting.resize(bodies.len().div_ceil(64).saturating_sub(self.resting.len()), 0);
        for (index, body) in bodies.iter_mut().enumerate() {
            if body.humanoid_id.is_some() {
                if let Some(gait) = &mut body.walk {
                    if gait.can_swim {
                        let (pool,depth)=pool_depth(ctx,self.pools,Aabb3::from_center_extents(body.pos,body.half_size));
                        gait.water(depth, body.pos, h);
                        // Driven walkers received gravity in the force pass.
                        // The swim controller supports their weight, so the
                        // velocity solver must see the same gravity-free
                        // baseline as the subsequent capsule integration.
                        if gait.swimming() && !body.movers.is_empty() {
                            body.lin_vel[1] += gravity * h;
                            body.freefall_y = gait.motion.velocity[1];
                        }
                        // Same terrain support journal as a buoy. Movement
                        // and a pending goal still keep the controller awake.
                        if body.movers.is_empty() && gait.resting_in_water() {
                            self.mark_resting(index,pool);
                        }
                    }
                }
                continue;
            }
            if let Some(pool) = self.apply_body(ctx, body, gravity, h, &mut i) {
                self.mark_resting(index, pool);
            }
        }
    }

    // Use the same member order as step so the per-frame volume cache
    // remains valid. Do not publish resting supports from a preview.
    pub(super) fn preview(&mut self, ctx: &world::WorldRef, body: &mut SimulatedAssembly,
        gravity: f64, h: f64, cursor: &mut usize, load: &mut AppliedLoad) {
        let (dv, dw) = self.velocity_change(ctx, body, gravity, h, cursor, *load);
        load.force = add3(load.force, scale3(dv, body.mass / h));
        if dw != [0.;3] {
            load.torque = add3(load.torque, body.momentum(scale3(dw, 1. / h)));
        }
    }

    pub(super) fn velocity_change(&mut self, ctx: &world::WorldRef, body: &mut SimulatedAssembly,
        gravity: f64, h: f64, cursor: &mut usize, load: AppliedLoad) -> ([f64;3], [f64;3]) {
        if body.humanoid_id.is_some() { return ([0.;3], [0.;3]); }
        let (linear, angular) = (body.lin_vel, body.ang_vel);
        if gravity == 0. && linear == [0.;3] && angular == [0.;3]
            && load.force == [0.;3] && load.torque == [0.;3] {
            *cursor += body.members.len().max(1);
            return ([0.;3], [0.;3]);
        }
        let (free, spin) = load.free_velocity(body, gravity, h);
        body.lin_vel = free;
        body.ang_vel = spin;
        self.apply_body(ctx, body, gravity, h, cursor);
        let dv = sub3(body.lin_vel, free);
        let dw = sub3(body.ang_vel, spin);
        body.lin_vel = linear;
        body.ang_vel = angular;
        (dv, dw)
    }

    fn apply_body(&mut self, ctx: &world::WorldRef, body: &mut SimulatedAssembly,
        gravity: f64, h: f64, cursor: &mut usize) -> Option<usize> {
        let mut displaced = 0.;
        let mut support=0;
        let mut gradient = 0.;
        let mut moment = [0.; 3];
        let mut spin_load = [0.; 3];
        let spinning = body.ang_vel != [0.; 3];
        let center = body.center();
        for part in body.parts() {
            let index = *cursor;
            *cursor += 1;
            let (pos, rot) = if body.members.is_empty() {
                (body.pos, body.rot)
            } else {
                compose_frame(body.pos, body.rot, *part.rel_pos, *part.rel_rot)
            };
            let mut spin = spinning.then(|| MeshSpin {
                world: body.ang_vel,
                omega: mul_mat_vec(&transpose_mat(&rot), body.ang_vel), load: None,
            });
            let (pool,wet)=pool_sample(ctx,self.pools,part.id,part.shape,pos,&rot,
                part.half_size,spin.as_mut());
            if wet.fraction <= 0. {
                continue;
            }
            if self.volumes.len() <= index {
                self.volumes.resize(index + 1, 0.);
            }
            if self.volumes[index] == 0. {
                let size = scale3(part.half_size, 2.);
                self.volumes[index] =
                    geometry::part_mass_properties::volume(ctx, part.id, size);
            }
            let volume = self.volumes[index] * wet.fraction;
            if displaced==0. {support=pool;}
            gradient += self.volumes[index] * wet.gradient;
            let arm = sub3(wet.center, center);
            if spinning && volume > 0. {
                let load = wet.spin_load.unwrap_or_else(|| {
                    let intrinsic = spin.as_ref().and_then(|s| s.load).unwrap_or_else(|| {
                        let local = spin.map_or_else(|| mul_mat_vec(&transpose_mat(&rot), body.ang_vel), |s| s.omega);
                        wet_spin(part.shape, part.half_size, &rot, pos, &wet, local)
                    });
                    mul_mat_vec(&rot, intrinsic)
                });
                spin_load = add3(spin_load, scale3(load, volume));
            }
            if spinning && displaced > 0. && volume > 0. {
                // Parallel-axis update about the wet centroid. Accumulate
                // J_water * omega directly, without a tensor or second pass.
                let delta = sub3(arm, scale3(moment, 1. / displaced));
                let weight = volume * (displaced / (displaced + volume));
                let tangent = cross3(body.ang_vel, delta);
                spin_load = add3(spin_load, scale3(cross3(delta, tangent), weight));
            }
            displaced += volume;
            moment = add3(moment, scale3(arm, volume));
        }
        if displaced > 0. && displaced.is_finite() {
            // A stationary wedge or mesh can lack an inertia tensor. Shift
            // the moment to its mass center only once it displaces water.
            if body.inertia.is_none() && (matches!(body.shape, 3 | 4)
                || geometry::assembly_inertia::is_mesh(ctx, &body.root_id)) {
                body.ensure_inertia(ctx);
                moment = add3(moment, scale3(sub3(center, body.center()), displaced));
            }
            if spinning {
                body.ensure_inertia(ctx);
                body.ang_vel = damp_wet_spin(body.ang_vel, spin_load, displaced, h, |v| body.spin(v));
            }
            respond(ctx, body, gravity, h, displaced, moment, gradient);
            // A turning point at the top of a bob is not equilibrium.
            if gravity > 0.
                && (1. - displaced / body.mass).abs() < 0.0002
                && moment[0].abs() + moment[2].abs() < 1.0e-6 * displaced
            {
                return Some(support);
            }
        }
        None
    }
}

// Angular momentum per unit displaced volume about a member's own wet
// center. Without this term a solid hull has no span until split by welds.
fn wet_spin(
    shape: u8, half: [f64; 3], rot: &[f64; 9], pos: [f64; 3],
    wet: &water::Immersion, omega: [f64; 3],
) -> [f64; 3] {
    if shape == 0 {
        let radius = half[0].min(half[1]).min(half[2]);
        let r2 = radius * radius;
        if wet.fraction >= 1. {
            return scale3(omega, 0.4 * r2);
        }
        let offset = sub3(wet.center, pos);
        let length = len3(offset);
        if length > 0. && radius > 0. {
            // Invert the centroid of a spherical cap. For a missing height
            // u (in diameters), centroid distance / radius = 3u²/(1+2u).
            let d = (length / radius).min(1.);
            let u = (d + (d * (d + 3.)).sqrt()) / 3.;
            let f = 1. - u;
            let fraction = f * f * (3. - 2. * f);
            // Irregular voxel cuts need not form a cap. Only use its
            // moments if the measured volume agrees with the centroid.
            if (fraction - wet.fraction).abs() <= 1.0e-7 {
                // Integrate disks from the pole, where the normalized
                // squared disk radius is 2z-z². Avoid subtracting nearly
                // equal full-sphere moments for shallow water.
                let h = 2. * f;
                let norm = 1. - h / 3.;
                let mean = h * (2. / 3. - h / 4.) / norm;
                let second = h * h * (0.5 - h / 5.) / norm;
                let axial = r2 * (second - mean * mean);
                let side = r2 * (2. * mean - second) / 4.;
                let axis = mul_mat_vec(&transpose_mat(rot), scale3(offset, 1. / length));
                return add3(scale3(omega, axial + side),
                    scale3(axis, (side - axial) * dot3(axis, omega)));
            }
        }
        return scale3(omega, 0.4 * r2 * wet.fraction.cbrt().powi(2));
    }
    if let Some((normal, height)) = wet.clip_plane {
        if shape == 5 {
            return capsule_slice(half,normal,height,Some(omega)).spin_load.unwrap_or_default();
        }
        if shape == 2 {
            return cylinder_spin(half, normal, height, wet.fraction, omega);
        }
        let center = mul_mat_vec(&transpose_mat(rot), sub3(wet.center, pos));
        if let Some(load) = wedge::clipped_spin(shape, half, normal, height, center, omega) {
            return load;
        }
    }
    if shape == 1 {
        // An axis-aligned cut at any local face shortens just that axis.
        // Its centroid has the maximum possible offset for this fraction.
        // For irregular cuts use a box fitted to the wet centroid.
        let offset = mul_mat_vec(&transpose_mat(rot), sub3(wet.center, pos));
        let variance: [f64; 3] = std::array::from_fn(|i| {
            let span = (half[i] - offset[i].abs()).max(half[i] * wet.fraction);
            span * span / 3.
        });
        let [x, y, z] = variance;
        return [(y+z)*omega[0], (x+z)*omega[1], (x+y)*omega[2]];
    }
    // Retain the primitive's axis ratios for curved and sloped members;
    // their partial immersion is approximated by an equal-volume scaling.
    let Some((_, tensor)) = geometry::assembly_inertia::unit_primitive(scale3(half, 2.), shape as i64)
        else { return [0.; 3] };
    let load = geometry::assembly_inertia::multiply(tensor, omega);
    if wet.fraction >= 1. { load } else { scale3(load, wet.fraction.cbrt().powi(2)) }
}

// Integrate in coordinates along the cylinder axis, uphill radius and
// transverse radius. The submerged interval along the axis is [-1,2q-1].
fn cylinder_spin(
    half: [f64; 3], normal: [f64; 3], height: f64, fraction: f64, omega: [f64; 3],
) -> [f64; 3] {
    let length = half[0];
    let radius = half[1].min(half[2]);
    let radial = normal[1].hypot(normal[2]);
    let a = length * normal[0].abs();
    let b = radius * radial;
    if b <= a * 1.0e-8 {
        let side = radius * radius / 4.;
        let cross = side + (length * fraction).powi(2) / 3.;
        return [2. * side * omega[0], cross * omega[1], cross * omega[2]];
    }
    let [mx, my, xx, xy, yy] = if a <= b * 1.0e-10 {
        let [area, first, second] = disk(height / b);
        [0., first, area / 3., 0., second]
    } else {
        let [x, y, xx, xy, yy, _, _] = cylinder_strip(a, b, height);
        [x, y, xx, xy, yy]
    };
    let inv = fraction.recip();
    let vx = length*length*(xx*inv - (mx*inv).powi(2)).max(0.);
    let vy = radius*radius*(yy*inv - (my*inv).powi(2)).max(0.);
    let vz = radius*radius*(1. - yy*inv).max(0.) / 3.;
    let cov = length*radius*normal[0].signum()*(xy*inv - mx*inv*my*inv);
    let u = normal[1] / radial;
    let v = normal[2] / radial;
    let x = omega[0];
    let y = u*omega[1]+v*omega[2];
    let z = u*omega[2]-v*omega[1];
    let ty = (vx+vz)*y-cov*x;
    let tz = (vx+vy)*z;
    [(vy+vz)*x-cov*y, u*ty-v*tz, v*ty+u*tz]
}

// The centroid handles bulk motion; this additional term accounts for
// opposite local velocities that cancel in the volume-weighted mean.
pub(crate) fn damp_wet_spin(angular: [f64;3], load: [f64; 3], displaced: f64, h: f64,
    spin: impl FnOnce([f64;3])->[f64;3]) -> [f64;3] {
    let power = dot3(angular, load);
    if power <= 1.0e-18 || !power.is_finite() {
        return angular;
    }
    let response = spin(load);
    let resistance = dot3(load, response);
    if resistance <= 0. || !resistance.is_finite() {
        return angular;
    }
    // The base angular damping below already covers slow viscous drag.
    // Use the RMS speed of the wet members for the speed-dependent part.
    // Bound the impulse by the minimum-energy step along this torque.
    let drag = 0.3 * h * (power / displaced).sqrt().min(60.);
    let impulse = drag / (1. + drag * resistance / power);
    sub3(angular, scale3(response, impulse))
}

pub(crate) fn wet_point_drag(mut linear:[f64;3], mut angular:[f64;3], arm:[f64;3],
    mass:f64, ratio:f64, h:f64, stiffness:f64, spin:impl FnOnce([f64;3])->[f64;3])
    -> ([f64;3],[f64;3]) {
    if dot3(arm, arm) < 1.0e-12 {
        let drag = h * ratio * (LINEAR_DRAG + 0.3 * len3(linear).min(60.));
        linear[0] /= 1. + drag;
        linear[1] /= 1. + drag + stiffness;
        linear[2] /= 1. + drag;
    } else {
        // The gradient describes vertical translation of the waterline.
        // Drag instead opposes all three components of the wet point's
        // velocity, including roll and pitch about the center of mass.
        linear[1] /= 1. + stiffness;
        let slip = add3(linear, cross3(angular, arm));
        let speed2 = dot3(slip, slip);
        if speed2 > 1.0e-18 {
            let drag = h * ratio * (LINEAR_DRAG + 0.3 * speed2.sqrt().min(60.));
            let twist = cross3(arm, slip);
            let rotational_response = if dot3(twist, twist) > 0. {
                spin(twist)
            } else {
                [0.; 3]
            };
            // Solve the implicit impulse along slip using the point's
            // inverse effective mass. The rotational term prevents the
            // impulse from reversing slip on a long, light lever.
            let rotational = mass * dot3(twist, rotational_response).max(0.) / speed2;
            let fraction = drag / (1. + drag * (1. + rotational));
            linear = sub3(linear, scale3(slip, fraction));
            angular = sub3(angular, scale3(rotational_response, fraction * mass));
        }
    }
    (linear,angular)
}

fn respond(
    ctx: &world::WorldRef,
    body: &mut SimulatedAssembly,
    gravity: f64,
    h: f64,
    displaced: f64,
    moment: [f64; 3],
    gradient: f64,
) {
    // Unit density in studs and mass units. Gravity has already been
    // integrated; cancel it exactly at neutral buoyancy. Implicit drag is
    // dissipative for any positive step, even for very light materials.
    let ratio = displaced / body.mass;
    body.lin_vel[1] += gravity * h * ratio;
    // Implicit vertical response: displacement(y + h*v) ≈ displacement(y)
    // - gradient*h*v. Thin plates can otherwise cross the entire waterline
    // in a single step and gain energy at every bounce.
    let stiffness = gravity * h * h * gradient / body.mass;
    let arm = scale3(moment, 1. / displaced);
    (body.lin_vel,body.ang_vel) = wet_point_drag(body.lin_vel,body.ang_vel,arm,
        body.mass,ratio,h,stiffness,|twist| {
            body.ensure_inertia(ctx);
            body.spin(twist)
        });

    // The vertical reaction acts at the combined center of displaced
    // water, not at the root. A centered box needs no inertia allocation.
    let torque = [-moment[2] * gravity, 0., moment[0] * gravity];
    if len3(torque) > 1.0e-8 * displaced {
        body.ensure_inertia(ctx);
        body.ang_vel = add3(body.ang_vel, body.spin(scale3(torque, h)));
    }
    body.ang_vel = scale3(body.ang_vel, 1. / (1. + 8. * h * ratio));
}

// Wake local objects when water appears around them, or when they are
// placed in an existing pond. Never adopt passive received assemblies.
#[derive(Default)]
pub(super) struct Watch {
    epoch: u64,
    terrain: Vec<Arc<str>>,
    cursor: Option<(u64, u64)>,
    header: Option<world::HeaderMark>,
}

impl Watch {
    pub(super) fn present(&self) -> bool {
        !self.terrain.is_empty()
    }

    pub(super) fn idle(&self, w: &world::World, last: u64) -> bool {
        self.epoch == w.nodes.terrain_epoch() && (self.terrain.is_empty() || last == w.nodes.epoch())
    }

    pub(super) fn published(&mut self, w: &world::World) {
        if !self.terrain.is_empty() {
            self.cursor = Some(w.nodes.sync_cursor());
        }
    }
}

pub(super) fn wake(
    ctx: &world::WorldRef,
    state: &mut LocalPhysicsState,
    root: &str,
    excluded: Option<&str>,
) {
    let w = ctx.borrow();
    let watch = &mut state.water;
    let edited = watch.epoch != w.nodes.terrain_epoch();
    if edited {
        watch.epoch = w.nodes.terrain_epoch();
        watch.terrain = w
            .nodes
            .class_ids("Terrain")
            .into_iter()
            .filter(|tid| {
                w.nodes.live_parent_str(tid).as_deref() == Some(root)
                    && exerts_force(ctx, tid)
            })
            .filter_map(|id| w.nodes.shared_id(&id)).collect();
    }
    let pools=&watch.terrain;
    if pools.is_empty() {return;}
    let mut consider = |id: &str, regions: &[Aabb3]| {
        if excluded == Some(id)
            || state.active_roots.contains(id)
            || (!edited && state.sleeping.contains_key(id))
            || w.nodes.server_owned(id) != Some(false)
            || !w.nodes.is_live(id)
            || !world::is_a(ctx, id, "BasePart")
            || read_bool(ctx, id, "Anchored") != Some(false)
            || !in_world_root(&w, id, root)
        {
            return;
        }
        let Some((pos, rot)) = read_part_frame(ctx, id) else { return };
        let Some(size) = read_part_size(ctx, id) else { return };
        let half = scale3(size, 0.5);
        if !regions.is_empty() {
            let bounds = Aabb3::from_center_extents(pos, world_extents(&rot, half));
            if !regions.iter().any(|area| area.overlaps(&bounds, TOUCH_MARGIN)) {
                return;
            }
        }
        let shape = geometry::simulation_shape(&w, id);
        if pools.iter().any(|tid|immersion(ctx,tid,id,shape,pos,&rot,half,false).fraction>0.) {
            state.active_roots.insert(id.to_owned());
        }
    };
    // Moved descendants can enter unchanged water outside this frame's flood bounds.
    let rescan = watch.header.is_some_and(|mark| {
        subtrees_need_scan(&w, mark, true, |id| consider(id, &[]))
    });
    // Changed parts may have moved into unchanged water in the same
    // frame. Only restrict the extra flood scan, never those direct edits.
    let mut regions = Vec::new();
    let mut general = false;
    let known = !rescan && watch.cursor.is_some_and(|cursor| {
        w.nodes.physics_changes_since(cursor, |id, bounds| {
            if pools.iter().any(|tid|id==tid.as_ref()) {
                if let Some(cells) = bounds {
                    regions.push(Aabb3::voxel_region(cells));
                } else {
                    general = true;
                }
            } else {
                consider(id, &[]);
            }
        })
    });
    if edited || !known {
        if !known || general { regions.clear(); }
        for n in w
            .nodes
            .materialized_values()
            .filter(|n| !n.server_owned && !n.destroyed)
        {
            consider(&n.id, &regions);
        }
    }
    watch.header = Some(w.nodes.header_mark());
    watch.published(&w);
}

/// Keep the same normalization as the horizontal observation, then
/// limit the combined vector in three dimensions in the swimming gait.
pub(super) fn vertical_input(intent: &Json) -> f64 {
    let Some([x, y, z]) = parse_vec3_any(intent.get("vector")) else {
        return 0.;
    };
    y / x.hypot(z).max(1.)
}
