//! `print_report` (AG-SC-41): how the surface of a shape comes out of an
//! FDM printer, by `qoob3d_core::mesh::printing` on the mesh the project
//! exports. A shape is measured as it stands; a part named as a string is
//! measured in the print pose it declares, with the faces it declares
//! visible (AG-PJ-06, AG-PJ-09), so a check cannot drift from the part. A
//! part that prints inside a host (`print_with`) lies as its host does.

use std::rc::Rc;

use qoob3d_core::mesh::printing::Printing;
use qoob3d_core::project::{Faces, Mesh, PrintPose};
use rhai::{Engine, Map};

use super::Shape;
use super::api::{Rr, non_negative, occt, options, positive, runtime};
use super::check::Parts;
use super::project::{dynamic, faces, turns};

/// The options of `print_report`.
const KNOWN: [&str; 6] = ["layer", "overhang", "step", "rotate", "visible", "hidden"];

/// What a report is made of: print settings, pose and visible faces.
/// Options replace what a part declares.
struct Asked {
    printing: Printing,
    pose: Option<PrintPose>,
    faces: Option<Faces>,
}

impl Asked {
    fn parse(o: &Map) -> Rr<Self> {
        let o = options(o, "print_report", &KNOWN)?;
        let mut printing = Printing::default();
        if let Some(v) = o.get("layer") {
            printing.layer_mm = positive(v, "print_report: layer")?;
        }
        if let Some(v) = o.get("step") {
            printing.step_mm = positive(v, "print_report: step")?;
        }
        if let Some(v) = o.get("overhang") {
            printing.overhang_deg = non_negative(v, "print_report: overhang")?;
            if printing.overhang_deg > 90.0 {
                return Err(runtime("print_report: overhang must be degrees from 0 to 90"));
            }
        }
        let pose = match o.get("rotate") {
            Some(rotate) => Some(PrintPose { rotate: turns("print_report:", rotate)?, count: 1 }),
            None => None,
        };
        let declared = faces("print_report", &o)?;
        Ok(Self { printing, pose, faces: declared.is_declared().then_some(declared) })
    }

    fn report(&self, shape: &Shape, mesh: Mesh, declared: (Option<PrintPose>, Faces)) -> Rr<Map> {
        let model =
            occt("print_report", shape.mesh_with_angle(mesh.deflection_mm, mesh.angle_deg))?.faces;
        let pose = self.pose.clone().or(declared.0);
        let seen = self.faces.as_ref().unwrap_or(&declared.1).mask(&model);
        // As it stands, or turned and stood on the bed.
        let posed = pose.map(|pose| pose.apply(&model));
        let found = posed.as_ref().unwrap_or(&model).print_surfaces(self.printing, seen.as_deref());
        dynamic(&found.summary(&model))
            .try_cast::<Map>()
            .ok_or_else(|| runtime("print_report: no report"))
    }
}

pub(super) fn register(engine: &mut Engine, mesh: Mesh, parts: &Rc<Parts>) {
    let as_it_stands = || (None, Faces::default());
    engine.register_fn("print_report", move |s: Shape| -> Rr<Map> {
        Asked::parse(&Map::new())?.report(&s, mesh, as_it_stands())
    });
    engine.register_fn("print_report", move |s: Shape, o: Map| -> Rr<Map> {
        Asked::parse(&o)?.report(&s, mesh, as_it_stands())
    });
    let named = |parts: &Rc<Parts>| {
        let parts = Rc::clone(parts);
        move |name: &str, o: &Map| -> Rr<Map> {
            let asked = Asked::parse(o)?;
            let shape = parts.shape(name)?;
            let Some(own) = parts.declared(name) else {
                return asked.report(&shape, mesh, as_it_stands());
            };
            let host = own.print_with.as_deref().and_then(|host| {
                parts.read(host);
                parts.declared(host)
            });
            let pose = host.map_or(own.print, |host| host.print);
            asked.report(&shape, mesh, (pose, own.faces))
        }
    };
    let by_name = named(parts);
    engine.register_fn("print_report", move |name: &str| by_name(name, &Map::new()));
    let by_name = named(parts);
    engine.register_fn("print_report", move |name: &str, o: Map| by_name(name, &o));
}
