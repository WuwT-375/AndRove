//! Borrow the baked closed surface for both air and water calculations.
type V = [f64; 3];
use crate::rust_host::world;
use std::{cell::RefCell,rc::Rc};
const SKIN_LIMIT:usize=2*1024*1024;

// Key by the decoded asset, not the part ID: clones can share one surface,
// and replacing the asset or changing fidelity cannot reuse stale geometry.
pub(in crate::rust_host) struct ReceivedSkin {
    hulls: std::sync::Weak<crate::physical_config::Hulls>,
    size: V,
    pub(in crate::rust_host) faces: Option<Box<[[V;3]]>>,
}
impl ReceivedSkin {
    fn bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.faces.as_deref().map_or(0,std::mem::size_of_val)
    }
}
thread_local! {
    static SKINS: RefCell<Vec<Rc<ReceivedSkin>>> = const { RefCell::new(Vec::new()) };
}

pub(in crate::rust_host) fn received_skin(w:&world::World,id:&str,size:V) -> Option<Rc<ReceivedSkin>> {
    let get=|key| {
        let (local,base)=world::stored_parts(w,id,key);
        local.or(base)
    };
    let config=get("PhysicalConfigData")?;
    let mode=get("CollisionFidelity")
        .as_ref().and_then(crate::physical_config::fidelity);
    let asset=crate::physical_config::collision_hulls(&config,mode)?;
    let hulls=std::sync::Arc::downgrade(&asset);
    SKINS.with(|cache| {
        let mut cache=cache.borrow_mut();
        if let Some(i)=cache.iter().rposition(|s| s.size==size && s.hulls.ptr_eq(&hulls)) {
            let skin=cache.remove(i);
            cache.push(skin.clone());
            return Some(skin);
        }
        let geometry=super::FixedGeometry::from_hulls(asset.scaled_to(size));
        let skin=Rc::new(ReceivedSkin{hulls,size,faces:geometry.into_fluid_faces()});
        let bytes=skin.bytes();
        if bytes<=SKIN_LIMIT {
            let mut used=cache.iter().map(|s|s.bytes()).sum::<usize>();
            while cache.len()>=64 || used+bytes>SKIN_LIMIT {
                used-=cache.remove(0).bytes();
            }
            cache.push(skin.clone());
        }
        Some(skin)
    })
}

pub(in crate::rust_host) fn rotated(faces:&[[V;3]], r:[f64;9])
    -> impl ExactSizeIterator<Item=Option<[V;3]>> + '_ {
    faces.iter().map(move |face| Some(face.map(|p| std::array::from_fn(|i|
        r[3*i]*p[0]+r[3*i+1]*p[1]+r[3*i+2]*p[2]))))
}

pub(in crate::rust_host) struct Surface<'a> {
    vertices: &'a [serde_json::Value],
    pub(in crate::rust_host) triangles: &'a [serde_json::Value],
    rotation: [f64; 9],
    half: V,
}

impl<'a> Surface<'a> {
    pub(in crate::rust_host) fn new(
        w: &'a crate::rust_host::world::World,
        id: &str,
        rotation: [f64; 9],
        half: V,
    ) -> Option<Self> {
        Self::from_field(w,id,rotation,half,false)
    }

    pub(in crate::rust_host) fn air(
        w: &'a world::World, id: &str, half: V,
    ) -> Option<Self> {
        Self::from_field(w,id,crate::rust_host::cframe::IDENTITY_ROT,half,true)
    }

    fn from_field(
        w: &'a world::World, id: &str, rotation: [f64;9], half: V, air: bool,
    ) -> Option<Self> {
        let data = crate::rust_host::world::local_data(w, id)?;
        let get = |key| {
            data.local_overrides
                .get(key)
                .or_else(|| data.properties.get(key))
        };
        let hull = if air {get("__AeroHull").and_then(|v|v.as_array())} else {None};
        if hull.is_none() { get("__MeshCovariance")?.as_array()?; }
        let precise = if air { get("__AeroGeometry").filter(|v| !v.is_null()) } else { None };
        let geo = precise.or_else(|| get("CollisionGeometry"))?;
        if geo["local_scaled"] != true {
            return None;
        }
        let vertices = geo["vertices"].as_array()?;
        let triangles = hull.or_else(|| geo["triangles"].as_array())?;
        if triangles.is_empty() {
            return None;
        }
        Some(Self {
            vertices,
            triangles,
            rotation,
            half,
        })
    }

    fn vertex(&self, index: &serde_json::Value) -> Option<V> {
        let v = self.vertices.get(index.as_u64()? as usize)?;
        let local = [v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?];
        // Air integration stays in part space; avoid a matrix multiply for
        // every corner, including shared vertices on tessellated surfaces.
        if self.rotation == crate::rust_host::cframe::IDENTITY_ROT {
            return Some(std::array::from_fn(|i| local[i] * self.half[i] * 2.));
        }
        Some(std::array::from_fn(|i| {
            (0..3)
                .map(|j| self.rotation[3 * i + j] * local[j] * self.half[j] * 2.)
                .sum()
        }))
    }

    pub(in crate::rust_host) fn triangle(&self, tri: &serde_json::Value) -> Option<[V; 3]> {
        Some([
            self.vertex(&tri[0])?,
            self.vertex(&tri[1])?,
            self.vertex(&tri[2])?,
        ])
    }
}
