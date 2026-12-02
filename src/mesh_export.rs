//! Editor-only OBJ and glTF export. Never changes the document or fetches remote assets.
use std::{collections::{HashMap, HashSet}, fmt::Write as _, io::Write as _, path::{Path, PathBuf}, fs::{self, OpenOptions}, sync::atomic::{AtomicU64, Ordering}};
use glam::{Vec2, Vec3};
use rbx_dom_weak::types::{Ref, Variant};
use rustudio_core::{assets, doc::{self, Document}, mesh};
use rustudio_render::{render::{self, MeshKind}, scene, skin};

pub(crate) trait MeshExporter {
    fn export(&self, doc: &Document, roots: &[Ref], path: &Path) -> Result<ExportReport, String>;
}

pub(crate) struct ExportReport { pub count: usize, pub skipped: usize, pub path: PathBuf }

pub(crate) struct ObjExporter { pub meters_per_stud: f32 }

// OBJ and glTF use the original Roblox Y-up, -Z-forward convention.
// Blender applies its own Y-up to Z-up conversion at import time.
fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}
#[derive(Clone, Copy)]
struct Corner { p: Vec3, n: Vec3, uv: Vec2 }

fn primitive(kind: MeshKind) -> Vec<Corner> {
    let mut out = Vec::new();
    for t in render::outline_triangles(kind) {
        let face = (t[1]-t[0]).cross(t[2]-t[0]).normalize_or_zero();
        let side = scene::decal_face_of(face).unwrap_or(1);
        for &p in t {
            let n = match kind {
                MeshKind::Ball => p.normalize_or_zero(),
                MeshKind::Cylinder if face.x.abs() < 0.5 => Vec3::new(0.0,p.y,p.z).normalize_or_zero(),
                _ => face,
            };
            out.push(Corner { p, n, uv: scene::decal_face_uv(side,p) });
        }
    }
    out
}
fn color(doc: &Document, r: Ref) -> [f32;3] {
    match doc.prop(r,"Color").or_else(|| doc.prop(r,"BrickColor")) {
        Some(Variant::Color3(c)) => [c.r,c.g,c.b],
        Some(Variant::Color3uint8(c)) => [c.r,c.g,c.b].map(|v| v as f32/255.0),
        Some(Variant::BrickColor(c)) => { let c=c.to_color3uint8(); [c.r,c.g,c.b].map(|v|v as f32/255.0) },
        _ => [0.64;3],
    }
}
fn build(doc: &Document, roots: &[Ref], scale: f32, mtl_name: &str, mut gltf: Option<&mut GltfScene>) -> Result<(String,String,usize,usize),String> {
    if !scale.is_finite() || scale <= 0.0 { return Err("Invalid export scale".into()); }
    let mut obj = format!("# RusTudio OBJ; Y-up; -Z-forward; meters per stud: {scale}\nmtllib {mtl_name}\n");
    let mut mtl = String::from("# RusTudio materials\n");
    let selected: HashSet<_> = roots.iter().copied().collect();
    let roots: Vec<_> = roots.iter().copied().filter(|r| {
        let mut cursor = *r;
        while let Some(i) = doc.dom.get_by_ref(cursor) {
            let parent = i.parent();
            if parent == cursor { break; }
            if selected.contains(&parent) { return false; }
            cursor = parent;
        }
        true
    }).collect();
    let mut stack: Vec<_> = roots.iter().rev().copied().map(|r|(r,String::new())).collect();
    let mut seen = HashSet::new();
    let mut meshes: HashMap<String, (mesh::MeshData, Option<std::sync::Arc<skin::Base>>)> = HashMap::new();
    let mut warnings = Vec::new();
    let mut count = 0usize;
    let mut index = 1usize;
    while let Some((r, parent)) = stack.pop() {
        if !seen.insert(r) { continue; }
        let Some(inst) = doc.dom.get_by_ref(r) else { warnings.push(format!("Missing instance: {r:?}")); continue; };
        let name = safe_name(&inst.name);
        let group = if parent.is_empty() { name.clone() } else { format!("{parent}_{name}") };
        stack.extend(inst.children().iter().rev().copied().map(|c|(c,group.clone())));
        let class = inst.class.as_str();
        if !doc::is_a(class,"BasePart") { continue; }
        // Stage each object: a failure must not leave partial faces or materials.
        let result = (|| -> Result<(String, String, usize), String> {
        let mut obj = String::new();
        let mut mtl = String::new();
        let mut index = index;
        let count = count + 1;
        let sp = scene::part_draw(doc,inst).ok_or_else(||format!("Missing transform: {}",inst.name))?;
        let mut xf = sp.draw.xf;
        let mut size = sp.draw.size;
        let mut rig = None;
        let mut baked_skin = false;
        let corners = if let Some(a) = &sp.mesh_asset {
            if a.id.starts_with("rustudio-truss:") {
                if !size.is_finite() || size.min_element() <= 0.0 || size.max_element()/size.min_element() > 4096.0 { return Err("Invalid or excessive truss dimensions".into()); }
                let style = a.id.rsplit(':').next().and_then(|v|v.parse::<u32>().ok()).ok_or("Invalid truss style")?;
                let (p,n,uv) = rustudio_core::truss::generate(size,style);
                p.into_iter().zip(n).zip(uv).map(|((p,n),uv)|Corner{p,n,uv}).collect::<Vec<_>>()
            } else {
            if !meshes.contains_key(&a.id) {
                if !assets::place_content_ok(&a.id) { return Err("Mesh access denied".into()); }
                let bytes = assets::cached_bytes(&a.id,doc.path.as_deref().and_then(Path::parent)).ok_or_else(||format!("Mesh not cached: {} ({})",inst.name,a.id))?;
                let data = mesh::parse(&bytes)?;
                let base = if data.skin.is_some() { skin::base(&a.id, &bytes) } else { None };
                meshes.insert(a.id.clone(),(data, base));
            }
            let (m, base) = &meshes[&a.id];
            if m.positions.len()!=m.normals.len() || m.positions.len()!=m.uvs.len() || m.positions.len()%3!=0 { return Err(format!("Invalid mesh attributes: {}",inst.name)); }
            let ext=(m.max-m.min).max(Vec3::splat(1e-4));
            let center=(m.max+m.min)*0.5;
            // Match game_view.rs: normalize by mesh bounds, then apply the
            // mesh's own scale/origin or MeshPart Size / InitialSize.
            if a.fit_to_part {
                if class == "MeshPart" {
                    if let Some(Variant::Vector3(v)) = doc.prop(r, "InitialSize") {
                        let initial = Vec3::new(v.x, v.y, v.z);
                        if initial.is_finite() && initial.min_element() > 1e-4 {
                            size *= ext / initial;
                        }
                    }
                }
            } else {
                size = ext * a.scale;
                xf.pos += xf.rot * a.offset;
                if a.origin { xf.pos += xf.rot * (center * a.scale); }
            }
            let try_skin = m.skin.is_some() && a.fit_to_part && (skin::part_has_bones(doc, r, &a.id)
                || skin::part_in_jointed_model(doc, r));
            if (try_skin || (gltf.is_some() && a.fit_to_part)) && m.skin.is_some() {
                let base = base.as_ref().ok_or("Invalid skin data")?;
                let len=base.positions.len();
                if len==0 || len%3!=0 || base.normals.len()!=len || base.uvs.len()!=len
                    || base.skin.corner_bones.len()!=len || base.skin.corner_weights.len()!=len
                    || base.corner_unique.len()!=len || base.firsts.iter().any(|&i|i as usize>=len)
                    || base.corner_unique.iter().any(|&i|i as usize>=base.firsts.len()) {
                    return Err("Malformed skin geometry".into());
                }
                // None means an undeformed rest pose, not a failed load.
                let pose = skin::pose(doc, r, base);
                let skin_scale = skin::scale_of(doc, r, base);
                let palette = pose.as_ref().map(|p| p.0.clone()).unwrap_or_else(|| vec![rustudio_core::math::Xform { pos: Vec3::ZERO, rot: glam::Mat3::IDENTITY }; base.skin.bones.len()]);
                let valid_skin = gltf.is_some() && base.whole && valid_weights(base);
                size = base.extent * skin_scale;
                if valid_skin {
                    rig = Some(Rig { base: base.clone(), palette, scale: skin_scale });
                    base.positions.iter().zip(&base.normals).zip(&base.uvs)
                        .map(|((&p,&n),&uv)| Corner { p,n,uv }).collect::<Vec<_>>()
                } else {
                    if gltf.is_some() { baked_skin = true; }
                    let (p,n) = match pose {
                        Some((palette, scale, origin)) => skin::deform(base, &palette, scale, origin),
                        None => (base.positions.clone(), base.normals.clone()),
                    };
                    if p.len() != n.len() || p.len() != base.uvs.len() || p.len() % 3 != 0 {
                        return Err("Invalid deformed mesh attributes".into());
                    }
                    p.into_iter().zip(n).zip(base.uvs.iter().copied())
                        .map(|((p,n),uv)| Corner { p,n,uv }).collect::<Vec<_>>()
                }
            } else {
                m.positions.iter().zip(&m.normals).zip(&m.uvs).map(|((&p,&n),&uv)| Corner{p:(p-center)/ext,n:n*ext,uv}).collect::<Vec<_>>()
            }
            }
        } else {
            if sp.draw.placeholder || (!doc::is_a(class,"Part") && !matches!(class,"WedgePart"|"CornerWedgePart")) { return Err(format!("Missing or unsupported geometry: {} ({class})",inst.name)); }
            primitive(sp.draw.mesh)
        };
        if !size.is_finite() || size.abs().min_element()<=0.0 { return Err(format!("Invalid size: {}",inst.name)); }
        if corners.is_empty() { return Err(format!("Empty geometry: {}",inst.name)); }
        let start_index = index;
        if corners.len()%3!=0 { return Err("Incomplete triangles".into()); }
        let c=color(doc,r).map(|v| if v.is_finite(){v.clamp(0.0,1.0)}else{1.0});
        let transparency=doc::f32_of(doc.prop(r,"Transparency")).unwrap_or(0.0);
        let alpha=if transparency.is_finite() {1.0-transparency.clamp(0.0,1.0)} else {1.0};
        if let Some(gltf) = gltf.as_deref_mut() {
            // Stage each complete object before mutating the output scene.
            let object = GltfObject::new(doc, r, &roots, &inst.name, xf, size, scale, &corners, c, alpha, rig)?;
            let next = index.checked_add(object.vertices.len()).ok_or("Too many vertices")?;
            if baked_skin {
                let message = format!("{}: incomplete or unsupported skin weights; exported static pose", inst.name);
                eprintln!("[glTF export] {message}");
                gltf.notes.push(message);
            }
            gltf.writer.object(doc, object);
            return Ok((obj, mtl, next));
        }
        writeln!(mtl,"newmtl mat_{count}\nKd {} {} {}\nd {alpha}\nillum 1\n",c[0],c[1],c[2]).unwrap();
        writeln!(obj,"o {count}_{name}\ng {group}\nusemtl mat_{count}").unwrap();
        for t in corners.chunks_exact(3) {
            let p = [t[0],t[1],t[2]].map(|v|xf.apply(v.p*size)*scale);
            let mut n = [t[0],t[1],t[2]].map(|v|(xf.rot*(v.n/size)).normalize_or_zero());
            let face=(p[1]-p[0]).cross(p[2]-p[0]).normalize_or_zero();
            if !p.iter().chain(n.iter()).all(|v|v.is_finite()) || !t.iter().all(|v|v.uv.is_finite()) { return Err(format!("Non-finite geometry: {}",inst.name)); }
            if face==Vec3::ZERO { continue; }
            for v in &mut n { if *v==Vec3::ZERO { *v=face; } }
            for j in 0..3 {
                writeln!(obj,"v {} {} {}\nvt {} {}\nvn {} {} {}",p[j].x,p[j].y,p[j].z,t[j].uv.x,1.0-t[j].uv.y,n[j].x,n[j].y,n[j].z).unwrap();
            }
            let [a,b,c]=if face.dot(n[0]+n[1]+n[2])<0.0 {[index,index+2,index+1]}else{[index,index+1,index+2]};
            writeln!(obj,"f {a}/{a}/{a} {b}/{b}/{b} {c}/{c}/{c}").unwrap();
            index=index.checked_add(3).ok_or("Too many vertices")?;
        }
        if index == start_index { return Err("No non-degenerate triangles".into()); }
        Ok((obj, mtl, index))
        })();
        match result {
            Ok((o, m, next)) => { obj.push_str(&o); mtl.push_str(&m); index = next; count += 1; }
            Err(e) => warnings.push(format!("{} ({class}, {r:?}): {e}", inst.name)),
        }
    }
    let format = if gltf.is_some() { "glTF" } else { "OBJ" };
    for w in &warnings { eprintln!("[{format} export] skipped: {w}"); }
    if let Some(gltf) = gltf { gltf.warnings = warnings.clone(); }
    if index==1 { return Err(format!("No exportable triangles selected: {}", warnings.join("; "))); }
    // The report lives in the OBJ itself; no extra sidecar to lose.
    writeln!(obj, "# Exported {count} objects; skipped {}", warnings.len()).unwrap();
    let skipped=warnings.len();
    for w in warnings { writeln!(obj, "# Skipped: {}", w.replace(['\r','\n'], " ")).unwrap(); }
    Ok((obj,mtl,count,skipped))
}
// Stage output in the destination directory. A failed write cannot truncate an
// existing export. OBJ material files use a fresh name if one already exists.
static EXPORT_SEQUENCE: AtomicU64 = AtomicU64::new(0);
fn unique_suffix() -> String {
    format!("{}_{}", std::process::id(), EXPORT_SEQUENCE.fetch_add(1, Ordering::Relaxed))
}
fn io_error(path: &Path, e: std::io::Error) -> String { format!("{}: {e}", path.display()) }
fn output_path(path: &Path, default_ext: &str, extensions: &[&str]) -> Result<PathBuf,String> {
    let path=if path.extension().is_none(){path.with_extension(default_ext)}else{path.to_path_buf()};
    if !path.extension().is_some_and(|e|extensions.iter().any(|x|e.eq_ignore_ascii_case(*x))) {
        return Err(format!("Choose a filename ending in {}",extensions.join(" or ")));
    }
    Ok(path)
}
fn write_atomic(path: &Path, data: &[u8]) -> Result<(),String> {
    let (temp, mut f)=loop {
        let temp=path.with_file_name(format!(".rustudio_export_{}.tmp",unique_suffix()));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(f)=>break (temp,f),
            Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>continue,
            Err(e)=>return Err(io_error(&temp,e)),
        }
    };
    let result=f.write_all(data).and_then(|_|f.sync_all());
    drop(f);
    let result=result.and_then(|_|fs::rename(&temp,path));
    if let Err(e)=result { let _=fs::remove_file(&temp); return Err(io_error(path,e)); }
    Ok(())
}
impl MeshExporter for ObjExporter {
    fn export(&self,doc:&Document,roots:&[Ref],path:&Path)->Result<ExportReport,String>{
        let path=output_path(path,"obj",&["obj"])?;
        let stem=path.file_stem().ok_or("Invalid OBJ filename")?.to_string_lossy();
        // ASCII material name is portable across OBJ readers; the OBJ itself
        // retains the exact selected filename, including spaces and Unicode.
        let stem=safe_name(&stem);
        let stem=if stem.is_empty(){"model"}else{&stem};
        let preferred=format!("{stem}.mtl");
        let (mtl_name,mtl_path)=if !path.with_file_name(&preferred).exists(){
            (preferred.clone(),path.with_file_name(&preferred))
        }else{loop{
            let name=format!("{stem}_{}.mtl",unique_suffix());
            let p=path.with_file_name(&name);
            if !p.exists(){break (name,p);}
        }};
        let (obj,mtl,count,skipped)=build(doc,roots,self.meters_per_stud,&mtl_name,None)?;
        // Reserve exclusively, never overwrite an existing material library.
        let mut f=OpenOptions::new().write(true).create_new(true).open(&mtl_path).map_err(|e|io_error(&mtl_path,e))?;
        let result=f.write_all(mtl.as_bytes()).and_then(|_|f.sync_all());
        drop(f);
        if let Err(e)=result {let _=fs::remove_file(&mtl_path);return Err(io_error(&mtl_path,e));}
        if let Err(e)=write_atomic(&path,obj.as_bytes()){let _=fs::remove_file(&mtl_path);return Err(e);}
        Ok(ExportReport{count,skipped,path})
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn primitive_triangles_have_outward_normals(){
        for kind in [MeshKind::Block,MeshKind::Ball,MeshKind::Cylinder,MeshKind::Wedge,MeshKind::CornerWedge] {
            let v=primitive(kind); assert!(!v.is_empty());
            for t in v.chunks_exact(3) { let f=(t[1].p-t[0].p).cross(t[2].p-t[0].p); assert!(f.dot(t[0].n+t[1].n+t[2].n)>=-1e-6); }
        }
    }
}

// glTF is right-handed Y-up, like Roblox. Blender's importer converts to Z-up.
// A skin is emitted per MeshPart, using the same palette as the renderer.
use glam::{Mat4, Quat};
use rustudio_core::math::Xform;
use serde_json::{json, Value};

pub(crate) struct GltfExporter { pub meters_per_stud: f32 }
struct Rig { base: std::sync::Arc<skin::Base>, palette: Vec<Xform>, scale: Vec3 }
fn valid_weights(base: &skin::Base) -> bool {
    let n = base.skin.bones.len();
    n > 0 && n <= 65536 && base.skin.corner_bones.len() == base.positions.len()
        && base.skin.corner_weights.len() == base.positions.len()
        && base.skin.corner_bones.iter().zip(&base.skin.corner_weights).all(|(ids, ws)| {
            ws.iter().all(|w| w.is_finite() && *w >= 0.0)
                && (ws.iter().sum::<f32>() - 1.0).abs() < 1e-4
                && ids.iter().zip(ws).all(|(&id, &w)| w == 0.0 || (id as usize) < n)
        })
}
fn compose(a: Xform, b: Xform) -> Xform {
    Xform { pos: a.apply(b.pos), rot: a.rot * b.rot }
}
fn trs(x: Xform, unit: f32) -> ( [f32;3], [f32;4] ) {
    ((x.pos * unit).to_array(), Quat::from_mat3(&x.rot).normalize().to_array())
}
fn matrix(x: Xform, unit: f32) -> [f32;16] {
    Mat4::from_rotation_translation(Quat::from_mat3(&x.rot).normalize(), x.pos * unit).to_cols_array()
}
fn finite_xf(x: Xform) -> bool { x.pos.is_finite() && x.rot.is_finite() }
struct GltfObject {
    name: String, parents: Vec<(Ref,String)>, xf: Xform, unit: f32,
    vertices: Vec<Corner>, source: Vec<usize>, color: [f32;3], alpha: f32, rig: Option<Rig>,
}
impl GltfObject {
    fn new(doc: &Document, r: Ref, roots: &[Ref], name: &str, xf: Xform, size: Vec3, unit: f32,
           corners: &[Corner], color: [f32;3], alpha: f32, rig: Option<Rig>) -> Result<Self,String> {
        if !finite_xf(xf) || !(xf.pos * unit).is_finite() || !Quat::from_mat3(&xf.rot).normalize().is_finite() { return Err("Invalid transform".into()); }
        let mut parents = Vec::new();
        let mut cursor = r;
        while !roots.contains(&cursor) {
            let Some(inst) = doc.dom.get_by_ref(cursor) else { break; };
            let parent = inst.parent();
            let Some(p) = doc.dom.get_by_ref(parent) else { break; };
            parents.push((parent,p.name.clone()));
            cursor = parent;
        }
        parents.reverse();
        if let Some(rig) = &rig {
            let bones = &rig.base.skin.bones;
            if rig.palette.len() != bones.len() || !rig.scale.is_finite() || !rig.palette.iter().all(|m| finite_xf(*m)) {
                return Err("Invalid skin palette".into());
            }
            for (i,b) in bones.iter().enumerate() {
                if !(b.pos * rig.scale * unit).is_finite() || !b.rot.is_finite() || !Quat::from_mat3(&b.rot).normalize().is_finite() || b.parent.is_some_and(|p| p >= bones.len() || p == i) {
                    return Err("Invalid bone transform or parent".into());
                }
                let mut cursor=b.parent;
                let mut steps=0;
                while let Some(p)=cursor {
                    if p>=bones.len() || steps>=bones.len() { return Err("Cyclic bone hierarchy".into()); }
                    cursor=bones[p].parent; steps+=1;
                }
            }
        }
        let mut vertices=Vec::new(); let mut source=Vec::new();
        for (i,t) in corners.chunks_exact(3).enumerate() {
            let mut v=[t[0],t[1],t[2]];
            for c in &mut v {
                c.p *= size * unit;
                // For skins the renderer starts with normals in mesh space.
                c.n = if let Some(rig)=&rig { (c.n / rig.base.extent).normalize_or_zero() }
                      else { (c.n / size).normalize_or_zero() };
                if !c.p.is_finite() || !c.n.is_finite() || !c.uv.is_finite() { return Err("Non-finite geometry".into()); }
            }
            let face=(v[1].p-v[0].p).cross(v[2].p-v[0].p).normalize_or_zero();
            if face==Vec3::ZERO {continue;}
            for c in &mut v { if c.n==Vec3::ZERO {c.n=face;} }
            let order=if face.dot(v[0].n+v[1].n+v[2].n)<0.0 {[0,2,1]}else{[0,1,2]};
            for j in order {vertices.push(v[j]);source.push(i*3+j);}
        }
        if vertices.is_empty(){return Err("No non-degenerate triangles".into());}
        Ok(Self {name:name.into(),parents,xf,unit,vertices,source,color,alpha,rig})
    }
}
#[derive(Default)]
struct GltfScene { writer: GltfWriter, warnings: Vec<String>, notes: Vec<String> }
#[derive(Default)]
struct GltfWriter {
    bin: Vec<u8>, views: Vec<Value>, accessors: Vec<Value>, nodes: Vec<Value>,
    meshes: Vec<Value>, materials: Vec<Value>, skins: Vec<Value>, roots: Vec<usize>,
    // Cache the node and its world-space pivot (studs) once per group.
    groups: HashMap<Ref,(usize,Xform)>,
}
impl GltfWriter {
    fn accessor(&mut self, bytes: &[u8], component: u32, kind: &str, count: usize, target: Option<u32>, bounds: Option<([f32;3],[f32;3])>) -> usize {
        while self.bin.len()%4!=0 {self.bin.push(0);}
        let mut view=json!({"buffer":0,"byteOffset":self.bin.len(),"byteLength":bytes.len()});
        if let Some(t)=target {view["target"]=json!(t);}
        let v=self.views.len(); self.views.push(view); self.bin.extend_from_slice(bytes);
        let mut accessor=json!({"bufferView":v,"componentType":component,"count":count,"type":kind});
        if let Some((min,max))=bounds {accessor["min"]=json!(min);accessor["max"]=json!(max);}
        let a=self.accessors.len(); self.accessors.push(accessor);a
    }
    fn floats(&mut self, values: impl IntoIterator<Item=f32>, kind: &str, count:usize, target:Option<u32>, bounds:Option<([f32;3],[f32;3])>)->usize {
        let data:Vec<u8>=values.into_iter().flat_map(f32::to_le_bytes).collect();
        self.accessor(&data,5126,kind,count,target,bounds)
    }
    fn node(&mut self, value:Value)->usize {let i=self.nodes.len();self.nodes.push(value);i}
    fn attach(&mut self, parent:Option<usize>, child:usize) {
        if let Some(p)=parent {
            if self.nodes[p].get("children").is_none(){self.nodes[p]["children"]=json!([]);}
            self.nodes[p]["children"].as_array_mut().unwrap().push(json!(child));
        } else {self.roots.push(child);}
    }
    fn object(&mut self, doc: &Document, obj:GltfObject) {
        let mut parent=None;
        let mut parent_world = Xform { pos: Vec3::ZERO, rot: glam::Mat3::IDENTITY };
        for (id,name) in &obj.parents {
            let (node, world) = if let Some(&cached) = self.groups.get(id) {
                cached
            } else {
                // Use exactly the Studio's Model pivot policy: PrimaryPart +
                // PivotOffset, explicit WorldPivotData, or descendant bounds.
                // Non-spatial containers inherit their parent's frame.
                let world = crate::part_drag::editor_model_pivot(doc, *id)
                    .filter(|p| finite_xf(*p) && (p.pos * obj.unit).is_finite()
                        && p.rot.determinant() > 0.0)
                    .map(Xform::orthonormalized)
                    .unwrap_or(parent_world);
                let local = compose(parent_world.inverse(), world);
                let (translation, rotation) = trs(local, obj.unit);
                let node = self.node(json!({"name":name,"translation":translation,"rotation":rotation}));
                self.attach(parent,node);
                self.groups.insert(*id,(node,world));
                (node,world)
            };
            parent=Some(node);
            parent_world=world;
        }
        // Part frames are already in world space in Roblox. glTF node TRS is
        // parent-local; rebasing avoids applying a Model's transform twice.
        let local_xf = compose(parent_world.inverse(), obj.xf);
        let mut obj=obj;
        let mut index_accessor=None;
        if obj.rig.is_none() && obj.vertices.len() <= u32::MAX as usize {
            let mut ids=HashMap::<[u32;8],u32>::new();
            let mut unique=Vec::new();
            let mut indices=Vec::with_capacity(obj.vertices.len());
            for v in &obj.vertices {
                let key=[v.p.x,v.p.y,v.p.z,v.n.x,v.n.y,v.n.z,v.uv.x,v.uv.y].map(|x|if x==0.0{0}else{x.to_bits()});
                let id=*ids.entry(key).or_insert_with(||{let i=unique.len() as u32;unique.push(*v);i});
                indices.push(id);
            }
            if unique.len().saturating_mul(32).saturating_add(indices.len().saturating_mul(4)) < obj.vertices.len().saturating_mul(32) {
                let bytes:Vec<u8>=indices.iter().flat_map(|&i|i.to_le_bytes()).collect();
                index_accessor=Some(self.accessor(&bytes,5125,"SCALAR",indices.len(),Some(34963),None));
                obj.vertices=unique;
            }
        }
        let count=obj.vertices.len();
        let (min,max)=obj.vertices.iter().fold((Vec3::splat(f32::INFINITY),Vec3::splat(f32::NEG_INFINITY)),|(min,max),v|(min.min(v.p),max.max(v.p)));
        let p=self.floats(obj.vertices.iter().flat_map(|v|v.p.to_array()),"VEC3",count,Some(34962),Some((min.to_array(),max.to_array())));
        let n=self.floats(obj.vertices.iter().flat_map(|v|v.n.to_array()),"VEC3",count,Some(34962),None);
        let uv=self.floats(obj.vertices.iter().flat_map(|v|v.uv.to_array()),"VEC2",count,Some(34962),None);
        let mut attrs=json!({"POSITION":p,"NORMAL":n,"TEXCOORD_0":uv});
        let skin_idx=if let Some(rig)=&obj.rig {
            let base=&rig.base;
            let bind:Vec<Xform>=base.skin.bones.iter().map(|b|Xform{pos:(b.pos-base.center)*rig.scale,rot:b.rot}).collect();
            let now:Vec<Xform>=bind.iter().zip(&rig.palette).map(|(&b,&pal)|compose(pal,b)).collect();
            // Inverse bind transforms map part-local vertices to joint-local
            // space. Joint globals include the original part transform.
            let ib=self.floats(bind.iter().flat_map(|b|matrix(b.inverse(),obj.unit)),"MAT4",bind.len(),None,None);
            let (translation,rotation)=trs(local_xf,obj.unit);
            let skeleton=self.node(json!({"name":format!("{}_Skeleton",obj.name),"translation":translation,"rotation":rotation}));
            self.attach(parent,skeleton);
            let mut joints=Vec::new();
            for (i,b) in base.skin.bones.iter().enumerate(){
                let frame=if let Some(p)=b.parent {compose(now[p].inverse(),now[i])}else{now[i]};
                let (translation,rotation)=trs(frame,obj.unit);
                joints.push(self.node(json!({"name":b.name,"translation":translation,"rotation":rotation})));
            }
            for (i,b) in base.skin.bones.iter().enumerate(){self.attach(Some(b.parent.map(|p|joints[p]).unwrap_or(skeleton)),joints[i]);}
            let ids:Vec<u8>=obj.source.iter().flat_map(|&c|{
                let mut ids=base.skin.corner_bones[c];
                for (id,&w) in ids.iter_mut().zip(&base.skin.corner_weights[c]){if w==0.0{*id=0;}}
                ids.into_iter().flat_map(u16::to_le_bytes)
            }).collect();
            let ja=self.accessor(&ids,5123,"VEC4",count,Some(34962),None);
            let wa=self.floats(obj.source.iter().flat_map(|&c|{let w=base.skin.corner_weights[c];let sum=w.iter().sum::<f32>();w.map(|v|v/sum)}),"VEC4",count,Some(34962),None);
            attrs["JOINTS_0"]=json!(ja);attrs["WEIGHTS_0"]=json!(wa);
            let i=self.skins.len();self.skins.push(json!({"joints":joints,"inverseBindMatrices":ib,"skeleton":skeleton}));Some(i)
        }else{None};
        let linear=|v:f32|if v<=0.04045{v/12.92}else{((v+0.055)/1.055).powf(2.4)};
        let [r,g,b]=obj.color.map(linear);
        let mat=self.materials.len();self.materials.push(json!({"name":obj.name,"pbrMetallicRoughness":{"baseColorFactor":[r,g,b,obj.alpha],"metallicFactor":0.0,"roughnessFactor":1.0},"alphaMode":if obj.alpha<1.0{"BLEND"}else{"OPAQUE"}}));
        let mut primitive=json!({"attributes":attrs,"material":mat,"mode":4});
        if let Some(i)=index_accessor{primitive["indices"]=json!(i);}
        let mesh=self.meshes.len();self.meshes.push(json!({"name":obj.name,"primitives":[primitive]}));
        let node=if let Some(s)=skin_idx{json!({"name":obj.name,"mesh":mesh,"skin":s})}else{
            let (translation,rotation)=trs(local_xf,obj.unit);json!({"name":obj.name,"mesh":mesh,"translation":translation,"rotation":rotation})
        };
        let i=self.node(node);self.attach(parent,i);
    }
    fn finish(self, warnings:Vec<String>, notes:Vec<String>, embedded:bool)->(Value,Vec<u8>){
        let mut buffer=json!({"byteLength":self.bin.len()});
        if embedded{buffer["uri"]=json!(format!("data:application/octet-stream;base64,{}",base64_data(&self.bin)));}
        let mut out=json!({"asset":{"version":"2.0","generator":"RusTudio"},"scene":0,"scenes":[{"nodes":self.roots}],"nodes":self.nodes,"meshes":self.meshes,"materials":self.materials,"accessors":self.accessors,"bufferViews":self.views,"buffers":[buffer],"extras":{"skippedObjects":warnings,"notes":notes}});
        if !self.skins.is_empty(){out["skins"]=json!(self.skins);}
        (out,self.bin)
    }
}
fn base64_data(bytes:&[u8])->String {
    const ALPHABET:&[u8;64]=b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out=String::with_capacity(bytes.len().div_ceil(3).saturating_mul(4));
    for c in bytes.chunks(3){
        let a=c[0] as usize;let b=c.get(1).copied().unwrap_or(0) as usize;let d=c.get(2).copied().unwrap_or(0) as usize;
        for i in [a>>2,((a&3)<<4)|(b>>4)]{out.push(ALPHABET[i] as char);}
        out.push(if c.len()>1{ALPHABET[((b&15)<<2)|(d>>6)] as char}else{'='});
        out.push(if c.len()>2{ALPHABET[d&63] as char}else{'='});
    }out
}
fn glb_bytes(mut json:Vec<u8>,mut bin:Vec<u8>)->Result<Vec<u8>,String>{
    while json.len()%4!=0{json.push(b' ');}while bin.len()%4!=0{bin.push(0);}
    let j=u32::try_from(json.len()).map_err(|_|"glTF JSON too large")?;
    let b=u32::try_from(bin.len()).map_err(|_|"glTF buffer too large")?;
    let total=28u32.checked_add(j).and_then(|v|v.checked_add(b)).ok_or("GLB exceeds 4 GiB")?;
    let mut out=Vec::new();out.extend_from_slice(b"glTF");out.extend_from_slice(&2u32.to_le_bytes());out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&j.to_le_bytes());out.extend_from_slice(b"JSON");out.extend(json);
    out.extend_from_slice(&b.to_le_bytes());out.extend_from_slice(b"BIN\0");out.extend(bin);Ok(out)
}
impl MeshExporter for GltfExporter {
    fn export(&self,doc:&Document,roots:&[Ref],path:&Path)->Result<ExportReport,String>{
        let path=output_path(path,"gltf",&["gltf","glb"])?;
        let binary=path.extension().is_some_and(|e|e.eq_ignore_ascii_case("glb"));
        if !binary && !path.extension().is_some_and(|e|e.eq_ignore_ascii_case("gltf")){return Err("Choose a .gltf or .glb filename".into());}
        let mut scene=GltfScene::default();
        let (_,_,count,skipped)=build(doc,roots,self.meters_per_stud,"",Some(&mut scene))?;
        let (json,bin)=scene.writer.finish(scene.warnings,scene.notes,!binary);
        let bytes=if binary{glb_bytes(serde_json::to_vec(&json).map_err(|e|e.to_string())?,bin)?}else{serde_json::to_vec_pretty(&json).map_err(|e|e.to_string())?};
        write_atomic(&path,&bytes)?;Ok(ExportReport{count,skipped,path})
    }
}
#[cfg(test)]
mod gltf_tests {
    use super::*;
    #[test] fn base64_padding(){assert_eq!(base64_data(b""),"");assert_eq!(base64_data(b"f"),"Zg==");assert_eq!(base64_data(b"fo"),"Zm8=");assert_eq!(base64_data(b"foo"),"Zm9v");}
    #[test] fn glb_header_and_alignment(){let b=glb_bytes(b"{}".to_vec(),vec![1,2,3]).unwrap();assert_eq!(&b[..4],b"glTF");assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize,b.len());assert_eq!(&b[16..20],b"JSON");assert_eq!(&b[28..32],b"BIN\0");assert_eq!(b.len()%4,0);}
    #[test] fn skin_bind_identity(){let x=Xform{pos:Vec3::new(1.0,2.0,3.0),rot:glam::Mat3::IDENTITY};let m=Mat4::from_cols_array(&matrix(x,0.28))*Mat4::from_cols_array(&matrix(x.inverse(),0.28));assert!(m.abs_diff_eq(Mat4::IDENTITY,1e-5));}
    #[test] fn static_triangle_document(){
        let mut w=GltfWriter::default();
        w.object(&Document::empty(), GltfObject{name:"Triangle".into(),parents:vec![],xf:Xform{pos:Vec3::Y,rot:glam::Mat3::IDENTITY},unit:0.28,
            vertices:[Vec3::ZERO,Vec3::X,Vec3::Y].into_iter().map(|p|Corner{p,n:Vec3::Z,uv:Vec2::ZERO}).collect(),source:vec![0,1,2],color:[1.0;3],alpha:1.0,rig:None});
        let (j,b)=w.finish(vec![],vec![],true);
        assert_eq!(j["asset"]["version"],json!("2.0"));
        assert_eq!(j["accessors"][0]["count"],json!(3));
        assert_eq!(j["buffers"][0]["byteLength"],json!(b.len()));
        assert!(j["buffers"][0]["uri"].as_str().unwrap().starts_with("data:application/octet-stream;base64,"));
        assert_eq!(j["scenes"][0]["nodes"],json!([0]));
    }
    #[test] fn accessor_alignment(){let mut w=GltfWriter::default();w.accessor(&[1,2],5123,"SCALAR",1,None,None);let a=w.floats([1.0,2.0,3.0],"VEC3",1,Some(34962),Some(([1.0,2.0,3.0],[1.0,2.0,3.0])));assert_eq!(a,1);assert_eq!(w.views[1]["byteOffset"],json!(4));}
}

#[cfg(test)]
mod export_integration_tests {
    use super::*;
    use rbx_dom_weak::{InstanceBuilder, types::{CFrame, Vector3}};

    #[test]
    fn export_nested_model_to_all_formats() {
        let mut doc = Document::new_place();
        let parent = doc.default_parent();
        let root = doc.insert(parent, InstanceBuilder::new("Model").with_name("ExportRoot"));
        let nested = doc.insert(root, InstanceBuilder::new("Model").with_name("Nested"));
        let mut selection = vec![root, nested, root];
        for shape in 0..5 {
            let r = doc.insert(nested, doc::new_part(&format!("Primitive{shape}"), shape,
                Vec3::new(shape as f32 * 6.0, 0.0, 0.0), Vec3::splat(2.0), [200,100,50]));
            selection.push(r);
        }
        doc.insert(nested, InstanceBuilder::new("TrussPart").with_name("Truss")
            .with_property("Size", Vector3::new(2.0, 8.0, 2.0))
            .with_property("CFrame", CFrame::identity()));
        let mesh_id="rbxtemp://rustudio/export-fixture/triangle";
        assets::register_generated(mesh_id,b"v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvn 0 0 1\nf 1/1/1 2/2/1 3/3/1\n".to_vec());
        doc.insert(nested,InstanceBuilder::new("MeshPart").with_name("MeshTriangle")
            .with_property("MeshId",mesh_id.to_owned())
            .with_property("Size",Vector3::new(2.0,2.0,2.0))
            .with_property("CFrame",CFrame::identity()));
        doc.insert(nested,InstanceBuilder::new("MeshPart").with_name("MissingMesh")
            .with_property("MeshId","rbxtemp://rustudio/export-fixture/missing".to_owned())
            .with_property("Size",Vector3::new(2.0,2.0,2.0))
            .with_property("CFrame",CFrame::identity()));
        let fixture_dir = std::env::var_os("RUSTUDIO_EXPORT_TEST_DIR").map(PathBuf::from);
        let dir = fixture_dir.clone().unwrap_or_else(||std::env::temp_dir().join(format!("rustudio_export_test_{}",unique_suffix())));
        fs::create_dir_all(&dir).unwrap();
        let obj = ObjExporter{meters_per_stud:0.28}.export(&doc,&selection,&dir.join("Modelo de teste.obj")).unwrap();
        assert_eq!(obj.count,7); assert_eq!(obj.skipped,1);
        let text=fs::read_to_string(&obj.path).unwrap();
        assert_eq!(text.lines().filter(|l|l.starts_with("o ")).count(),7);
        assert!(text.lines().any(|l|l.starts_with("f ")));
        let mtl=text.lines().find_map(|l|l.strip_prefix("mtllib ")).unwrap();
        assert!(dir.join(mtl).is_file());
        let exporter=GltfExporter{meters_per_stud:0.28};
        let gltf=exporter.export(&doc,&selection,&dir.join("model.gltf")).unwrap();
        assert_eq!(gltf.count,7); assert_eq!(gltf.skipped,1);
        let json:Value=serde_json::from_slice(&fs::read(&gltf.path).unwrap()).unwrap();
        assert_eq!(json["meshes"].as_array().unwrap().len(),7);
        assert!(json["nodes"].as_array().unwrap().iter().any(|n|n["name"]=="Nested"));
        let glb=exporter.export(&doc,&selection,&dir.join("model.glb")).unwrap();
        assert_eq!(glb.count,7); assert_eq!(glb.skipped,1);
        let bytes=fs::read(&glb.path).unwrap();
        assert_eq!(&bytes[..4],b"glTF");
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize,bytes.len());
        let json_len=u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let json:Value=serde_json::from_slice(&bytes[20..20+json_len]).unwrap();
        assert_eq!(json["meshes"].as_array().unwrap().len(),7);
        assets::unregister_generated(mesh_id);
        if fixture_dir.is_none(){fs::remove_dir_all(dir).unwrap();}
    }

    // Read the serialized TRS back, rather than testing only the helper math.
    fn node_frame(node: &Value, unit: f32) -> Xform {
        let t: [f32;3] = serde_json::from_value(node["translation"].clone()).unwrap();
        let q: [f32;4] = serde_json::from_value(node["rotation"].clone()).unwrap();
        Xform { pos: Vec3::from_array(t) / unit,
            rot: glam::Mat3::from_quat(Quat::from_array(q)) }
    }

    fn assert_frame(actual: Xform, expected: Xform) {
        assert!(actual.pos.abs_diff_eq(expected.pos, 1e-4), "{actual:?} != {expected:?}");
        assert!(actual.rot.abs_diff_eq(expected.rot, 1e-5), "{actual:?} != {expected:?}");
    }

    #[test]
    fn gltf_model_pivots_preserve_nested_world_transforms() {
        let mut doc = Document::new_place();
        let parent = doc.default_parent();
        let outer = Xform::from_orientation_deg(Vec3::new(35.0, 8.0, -20.0), Vec3::new(0.0, 37.0, 0.0));
        let inner = Xform::from_orientation_deg(Vec3::new(39.0, 12.0, -17.0), Vec3::new(15.0, -25.0, 30.0));
        let part_frame = Xform::from_orientation_deg(Vec3::new(41.0, 13.0, -15.0), Vec3::new(20.0, 60.0, -10.0));
        let offset = Xform::from_orientation_deg(Vec3::new(0.5, 1.0, -0.25), Vec3::new(0.0, 10.0, 0.0));
        let root = doc.insert(parent, InstanceBuilder::new("Model").with_name("OuterPivot")
            .with_property("WorldPivotData", Variant::OptionalCFrame(Some(outer.to_cframe()))));
        let nested = doc.insert(root, InstanceBuilder::new("Model").with_name("InnerPivot")
            .with_property("WorldPivotData", Variant::OptionalCFrame(Some(inner.to_cframe()))));
        let folder = doc.insert(nested, InstanceBuilder::new("Folder").with_name("Container"));
        let part = doc.insert(folder, InstanceBuilder::new("Part").with_name("PivotPart")
            .with_property("Size", Vector3::new(2.0, 4.0, 3.0))
            .with_property("CFrame", part_frame.to_cframe())
            .with_property("PivotOffset", offset.to_cframe()));
        doc.set_prop_live(nested, rbx_dom_weak::ustr("PrimaryPart"), Variant::Ref(part));
        let fallback = doc.insert(root, InstanceBuilder::new("Model").with_name("BoundsPivot"));
        let bounds_center = Vec3::new(50.0, 4.0, -10.0);
        doc.insert(fallback, doc::new_part("BoundsPart", 1, bounds_center, Vec3::splat(2.0), [200,100,50]));
        let unit = 0.28;
        let mut scene = GltfScene::default();
        let (_,_,count,skipped) = build(&doc,&[root],unit,"",Some(&mut scene)).unwrap();
        assert_eq!((count,skipped),(2,0));
        let (json,_) = scene.writer.finish(scene.warnings,scene.notes,false);
        let nodes = json["nodes"].as_array().unwrap();
        let find = |name: &str| nodes.iter().position(|n| n["name"] == name).unwrap();
        let root_i = find("OuterPivot"); let nested_i = find("InnerPivot");
        let folder_i = find("Container"); let part_i = find("PivotPart");
        let fallback_i = find("BoundsPivot");
        assert_eq!(json["scenes"][0]["nodes"],json!([root_i]));
        assert!(nodes[root_i]["children"].as_array().unwrap().contains(&json!(nested_i)));
        assert_eq!(nodes[nested_i]["children"],json!([folder_i]));
        assert_eq!(nodes[folder_i]["children"],json!([part_i]));
        let root_world = node_frame(&nodes[root_i],unit);
        let nested_world = compose(root_world,node_frame(&nodes[nested_i],unit));
        let folder_world = compose(nested_world,node_frame(&nodes[folder_i],unit));
        assert_frame(root_world,outer);
        assert_frame(nested_world,compose(part_frame,offset)); // PrimaryPart overrides WorldPivotData.
        assert_frame(folder_world,nested_world);
        assert_frame(compose(folder_world,node_frame(&nodes[part_i],unit)),part_frame);
        let fallback_world = compose(root_world,node_frame(&nodes[fallback_i],unit));
        assert_frame(fallback_world,Xform{pos:bounds_center,rot:glam::Mat3::IDENTITY});
    }

    #[test]
    fn gltf_model_pivot_keeps_skin_joint_world_frame() {
        let mut doc = Document::new_place();
        let parent = doc.default_parent();
        let model_frame = Xform::from_orientation_deg(Vec3::new(9.0, 12.0, -8.0), Vec3::new(10.0, 30.0, 0.0));
        let part_frame = Xform::from_orientation_deg(Vec3::new(12.0, 16.0, -7.0), Vec3::new(0.0, 45.0, 15.0));
        let model = doc.insert(parent, InstanceBuilder::new("Model").with_name("SkinModel")
            .with_property("WorldPivotData", Variant::OptionalCFrame(Some(model_frame.to_cframe()))));
        let bone = Xform::from_orientation_deg(Vec3::new(0.0, 2.0, 0.0), Vec3::new(10.0, 0.0, 0.0));
        let identity = Xform { pos: Vec3::ZERO, rot: glam::Mat3::IDENTITY };
        let positions = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
        let base = std::sync::Arc::new(skin::Base {
            positions: positions.clone(), normals: vec![Vec3::Z;3], uvs: vec![Vec2::ZERO;3],
            colors: vec![glam::Vec4::ONE;3], extent: Vec3::ONE, center: Vec3::ZERO,
            skin: mesh::Skin {
                bones: vec![mesh::SkinBone { name: "Joint".into(), parent: None, rot: bone.rot, pos: bone.pos }],
                corner_bones: vec![[0;4];3], corner_weights: vec![[1.0,0.0,0.0,0.0];3],
                corner_vertex: vec![0,1,2], vertex_bones: vec![], vertex_weights: vec![],
            }, firsts: vec![0,1,2], corner_unique: vec![0,1,2], facs: None, whole: true,
        });
        let unit = 0.28;
        let mut writer = GltfWriter::default();
        writer.object(&doc, GltfObject { name: "SkinMesh".into(), parents: vec![(model,"SkinModel".into())],
            xf: part_frame, unit, vertices: positions.into_iter().map(|p| Corner {p,n:Vec3::Z,uv:Vec2::ZERO}).collect(),
            source: vec![0,1,2], color:[1.0;3], alpha:1.0,
            rig: Some(Rig {base,palette:vec![identity],scale:Vec3::ONE}) });
        let (json,bin) = writer.finish(vec![],vec![],false);
        let nodes = json["nodes"].as_array().unwrap();
        let find = |name: &str| nodes.iter().position(|n| n["name"] == name).unwrap();
        let model_i = find("SkinModel"); let skel_i = find("SkinMesh_Skeleton");
        let joint_i = find("Joint"); let mesh_i = find("SkinMesh");
        assert!(nodes[model_i]["children"].as_array().unwrap().contains(&json!(skel_i)));
        assert!(nodes[model_i]["children"].as_array().unwrap().contains(&json!(mesh_i)));
        assert_eq!(nodes[skel_i]["children"],json!([joint_i]));
        let skeleton_world = compose(node_frame(&nodes[model_i],unit),node_frame(&nodes[skel_i],unit));
        assert_frame(skeleton_world,part_frame);
        let joint_world = compose(skeleton_world,node_frame(&nodes[joint_i],unit));
        assert_frame(joint_world,compose(part_frame,bone));
        // The joint global matrix times the unchanged inverse bind must still
        // map bind-pose vertices into the original part's world frame.
        let ib = json["skins"][0]["inverseBindMatrices"].as_u64().unwrap() as usize;
        let view = json["accessors"][ib]["bufferView"].as_u64().unwrap() as usize;
        let start = json["bufferViews"][view]["byteOffset"].as_u64().unwrap() as usize;
        let mut values = [0.0f32;16];
        for (v,b) in values.iter_mut().zip(bin[start..start+64].chunks_exact(4)) {
            *v = f32::from_le_bytes(b.try_into().unwrap());
        }
        let skin_world = Mat4::from_cols_array(&matrix(joint_world,unit)) * Mat4::from_cols_array(&values);
        assert!(skin_world.abs_diff_eq(Mat4::from_cols_array(&matrix(part_frame,unit)),1e-5));
    }

    #[test]
    fn obj_preserves_y_up_world_geometry() {
        let mut doc = Document::new_place();
        let parent = doc.default_parent();
        let center = Vec3::new(1.0, 5.0, 2.0);
        let size = Vec3::new(2.0, 8.0, 3.0);
        let part = doc.insert(parent, doc::new_part("OrientationProbe", 1,
            center, size, [200, 100, 50]));
        let (obj, _, count, skipped) = build(&doc, &[part], 1.0, "probe.mtl", None).unwrap();
        assert_eq!((count, skipped), (1, 0));
        assert!(obj.starts_with("# RusTudio OBJ; Y-up; -Z-forward;"));
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for line in obj.lines().filter_map(|l| l.strip_prefix("v ")) {
            let mut fields = line.split_whitespace().map(|x| x.parse::<f32>().unwrap());
            let p = Vec3::new(fields.next().unwrap(), fields.next().unwrap(), fields.next().unwrap());
            lo = lo.min(p);
            hi = hi.max(p);
        }
        assert!((hi - lo).abs_diff_eq(size, 1e-5));
        assert!(((hi + lo) * 0.5).abs_diff_eq(center, 1e-5));
        if let Some(dir) = std::env::var_os("RUSTUDIO_EXPORT_TEST_DIR") {
            let dir = PathBuf::from(dir);
            fs::create_dir_all(&dir).unwrap();
            ObjExporter { meters_per_stud: 1.0 }.export(&doc, &[part], &dir.join("orientation.obj")).unwrap();
            GltfExporter { meters_per_stud: 1.0 }.export(&doc, &[part], &dir.join("orientation.glb")).unwrap();
        }
    }

    #[test]
    fn atomic_write_preserves_existing_file_and_reports_invalid_directory() {
        let dir=std::env::temp_dir().join(format!("rustudio_export_io_{}",unique_suffix()));
        fs::create_dir(&dir).unwrap();
        let path=dir.join("modelo com espaço.glb");
        write_atomic(&path,b"old").unwrap();
        write_atomic(&path,b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(),b"new");
        assert!(write_atomic(&dir.join("absent/sub/file.glb"),b"bad").is_err());
        assert_eq!(fs::read(&path).unwrap(),b"new");
        assert_eq!(fs::read_dir(&dir).unwrap().count(),1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn static_indexing_keeps_triangle_order() {
        let mut w=GltfWriter::default();
        let vertices=[Vec3::ZERO,Vec3::X,Vec3::Y,Vec3::ZERO,Vec3::Y,Vec3::NEG_X]
            .into_iter().map(|p|Corner{p,n:Vec3::Z,uv:Vec2::ZERO}).collect();
        w.object(&Document::empty(), GltfObject{name:"Quad".into(),parents:vec![],xf:Xform{pos:Vec3::ZERO,rot:glam::Mat3::IDENTITY},unit:1.0,
            vertices,source:(0..6).collect(),color:[1.0;3],alpha:1.0,rig:None});
        let prim=&w.meshes[0]["primitives"][0];
        let ia=prim["indices"].as_u64().unwrap() as usize;
        let pa=prim["attributes"]["POSITION"].as_u64().unwrap() as usize;
        assert_eq!(w.accessors[ia]["count"],json!(6));
        assert_eq!(w.accessors[pa]["count"],json!(4));
        let view=w.accessors[ia]["bufferView"].as_u64().unwrap() as usize;
        let off=w.views[view]["byteOffset"].as_u64().unwrap() as usize;
        let ids:Vec<_>=w.bin[off..off+24].chunks_exact(4).map(|b|u32::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(ids,vec![0,1,2,0,2,3]);
    }
}
