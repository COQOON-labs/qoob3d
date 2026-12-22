use std::path::Path;

use super::*;

#[test]
fn size_parsing() {
    assert_eq!(parse_size("1280x800"), Ok([1280, 800]));
    assert_eq!(parse_size("64X64"), Ok([64, 64]));
    assert!(parse_size("1280").is_err());
    assert!(parse_size("0x10").is_err());
    assert!(parse_size("99999x10").is_err());
}

#[test]
fn cli_definition_is_valid() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
}

#[test]
fn ag_mc_13_mcp_takes_a_project_folder_or_a_workspace_root_never_both() {
    let parse = |args: &[&str]| Cli::try_parse_from(args).map(|cli| cli.command);
    let folder = PathBuf::from("models/demo");
    assert!(matches!(parse(&["qoob3d", "mcp"]), Ok(Some(Command::Mcp { dir: None, root: None }))));
    assert!(matches!(
        parse(&["qoob3d", "mcp", "models/demo"]),
        Ok(Some(Command::Mcp { dir: Some(dir), root: None })) if dir == folder
    ));
    assert!(matches!(
        parse(&["qoob3d", "mcp", "--root", "models/demo"]),
        Ok(Some(Command::Mcp { dir: None, root: Some(root) })) if root == folder
    ));
    assert!(parse(&["qoob3d", "mcp", "models/demo", "--root", "models"]).is_err());
}

#[test]
fn wa_op_05_bundle_goes_to_the_applications_folder_unless_told_otherwise() {
    let parse = |args: &[&str]| Cli::try_parse_from(args).map(|cli| cli.command);
    assert!(matches!(
        parse(&["qoob3d", "bundle"]),
        Ok(Some(Command::Bundle { dir, link: false })) if dir == Path::new("/Applications")
    ));
    assert!(matches!(
        parse(&["qoob3d", "bundle", "apps", "--link"]),
        Ok(Some(Command::Bundle { dir, link: true })) if dir == Path::new("apps")
    ));
}

/// AG-MC-17..19: the picture `render-project` takes from its arguments.
#[test]
fn render_project_takes_views_or_a_photo_camera_a_section_and_a_limit() {
    let picture = |extra: &[&str]| {
        let args = [&["qoob3d", "render-project", "d", "--out", "x.png"][..], extra].concat();
        match Cli::try_parse_from(args).map(|cli| cli.command) {
            Ok(Some(Command::RenderProject(args))) => Ok(args.picture()),
            Ok(other) => panic!("{other:?}"),
            Err(e) => Err(e.kind()),
        }
    };
    let plain = picture(&[]).expect("defaults");
    assert_eq!(plain.shots, [Shot::View(ViewPreset::Iso)]);
    assert_eq!((plain.look, plain.thin_mm), (Look::default(), None));
    let sheet = picture(&["--views", "front,top"]).expect("a sheet");
    assert_eq!(sheet.shots, [Shot::View(ViewPreset::Front), Shot::View(ViewPreset::Top)]);

    // Negative numbers are values, not flags.
    let photo = picture(&[
        "--camera",
        "-120,90.5,70,0,0,-10",
        "--focal",
        "35",
        "--roll",
        "-5",
        "--section",
        "yz:-2.5",
        "--thin",
        "0.4",
        "--size",
        "600x400",
    ])
    .expect("a photo camera");
    let camera = PhotoCamera {
        eye: [-120.0, 90.5, 70.0],
        target: [0.0, 0.0, -10.0],
        roll_deg: -5.0,
        lens: Lens::FocalMm(35.0),
        optics: Optics::default(),
    };
    assert_eq!(photo.shots, [Shot::Photo(camera)]);
    assert_eq!(photo.look.section, Some(Section { axis: 0, offset: -2.5 }));
    assert_eq!((photo.thin_mm, photo.size), (Some(0.4), [600, 400]));
    // Without a lens it is a normal one; a field of view replaces it.
    let lens = |extra: &[&str]| match picture(extra).expect("a camera").shots[..] {
        [Shot::Photo(camera)] => camera.lens,
        ref other => panic!("{other:?}"),
    };
    assert_eq!(lens(&["--camera", "1,2,3,4,5,6"]), Lens::FocalMm(50.0));
    assert_eq!(lens(&["--camera", "1,2,3,4,5,6", "--fov", "40"]), Lens::FovDeg(40.0));
    let axes = [("yz:0", 0), ("xz:1", 1), ("xy:2", 2)];
    for (section, axis) in axes {
        let look = picture(&["--section", section]).expect("a section").look;
        assert_eq!(look.section, Some(Section { axis, offset: axis as f32 }), "{section}");
    }

    for refused in [
        &["--camera", "1,2,3,4,5,6", "--view", "top"][..],
        &["--camera", "1,2,3,4,5,6", "--views", "top,front"],
        &["--camera", "1,2,3,4,5,6", "--region", "0,0,0,1,1,1"],
        &["--camera", "1,2,3,4,5,6", "--fov", "40", "--focal", "35"],
        &["--camera", "1,2,3,1,2,3"],
        &["--camera", "1,2,3"],
        &["--fov", "40"],
        &["--focal", "2"],
        &["--section", "zz:0"],
        &["--section", "yz"],
        &["--thin", "0"],
    ] {
        assert!(picture(refused).is_err(), "{refused:?} must be refused");
    }
}

/// AG-MC-30: `--crop` renders a part of a photo camera's picture.
#[test]
fn render_project_takes_a_crop_of_a_photo_cameras_picture() {
    let picture = |extra: &[&str]| {
        let args = [&["qoob3d", "render-project", "d", "--out", "x.png"][..], extra].concat();
        match Cli::try_parse_from(args).map(|cli| cli.command) {
            Ok(Some(Command::RenderProject(args))) => Ok(args.picture()),
            Ok(other) => panic!("{other:?}"),
            Err(e) => Err(e.kind()),
        }
    };
    let camera = ["--camera", "1,2,3,4,5,6"];
    let with = |extra: &[&str]| picture(&[&camera[..], extra].concat());
    assert_eq!(with(&[]).expect("no crop").look.crop, None);
    // The picture may be larger than an image when only a part is drawn.
    let part = with(&["--size", "20000x15000", "--crop", "7500,5000,800,600"]).expect("a crop");
    assert_eq!((part.size, part.look.crop), ([20000, 15000], Some([7500, 5000, 800, 600])));
    assert_eq!(part.look.shown(part.size), [800, 600]);
    assert_eq!(with(&[]).expect("no crop").look.shown([640, 480]), [640, 480]);
    for refused in
        [&["--crop", "0,0,800"][..], &["--crop", "0,0,8,600"], &["--crop", "0,0,800,9000"]]
    {
        assert!(with(refused).is_err(), "{refused:?} must be refused");
    }
    assert!(picture(&["--crop", "0,0,800,600"]).is_err(), "a crop needs a camera");
    assert!(with(&["--size", "40000x100"]).is_err(), "40000 pixels");
}

/// AG-MC-28: `--print-surfaces` alone means the usual settings; MCP always
/// passes them as `--print-surfaces=LAYER,OVERHANG,STEP`.
#[test]
fn render_project_colours_the_print_surfaces_with_the_usual_or_given_settings() {
    let print = |extra: &[&str]| {
        let args = [&["qoob3d", "render-project", "d", "--out", "x.png"][..], extra].concat();
        match Cli::try_parse_from(args).map(|cli| cli.command) {
            Ok(Some(Command::RenderProject(args))) => Ok(args.picture().print),
            Ok(other) => panic!("{other:?}"),
            Err(e) => Err(e.kind()),
        }
    };
    assert_eq!(print(&[]), Ok(None));
    assert_eq!(print(&["--print-surfaces"]), Ok(Some(Printing::default())));
    // A view after the flag is no value of it.
    assert_eq!(print(&["--print-surfaces", "--view", "top"]), Ok(Some(Printing::default())));
    let fine = Printing { layer_mm: 0.08, overhang_deg: 50.0, step_mm: 0.3 };
    assert_eq!(print(&["--print-surfaces=0.08,50,0.3"]), Ok(Some(fine)));
    for refused in [
        &["--print-surfaces=0.2"][..],
        &["--print-surfaces=0,45,0.4"],
        &["--print-surfaces=0.2,95,0.4"],
        &["--print-surfaces", "--thin", "0.4"],
        &["--print-surfaces", "--edges", "#FFE600"],
    ] {
        assert!(print(refused).is_err(), "{refused:?} must be refused");
    }
}
