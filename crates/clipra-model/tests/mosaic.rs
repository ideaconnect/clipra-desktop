//! The mobile `MosaicTest`: mosaic cells (#17), and clips added to them and moved between them.

use std::collections::HashMap;

use clipra_model::*;

fn format(layout: Layout, ratio: AspectRatio) -> Format {
    Format {
        ratio,
        layout,
        ..Format::default()
    }
}

fn portrait(layout: Layout) -> Format {
    format(layout, AspectRatio::Portrait9x16)
}

fn rect(left: f32, top: f32, width: f32, height: f32) -> CellRect {
    CellRect {
        left,
        top,
        width,
        height,
    }
}

fn clip(id: &str, duration_us: i64) -> Clip {
    Clip {
        source: Some(MediaRef::new("m", 0, duration_us)),
        ..Clip::new(id, ClipType::Video, 0, duration_us)
    }
}

fn mosaic(name: &str, format: Format) -> Project {
    Project {
        format,
        ..Project::new("p", name)
    }
}

#[test]
fn cells_follow_the_design() {
    // Splits stack in a portrait frame and sit side by side otherwise.
    assert_eq!((1, 2), Cells::grid(&portrait(Layout::Split2)));
    assert_eq!((1, 3), Cells::grid(&portrait(Layout::Split3)));
    assert_eq!(
        (2, 1),
        Cells::grid(&format(Layout::Split2, AspectRatio::Landscape16x9))
    );
    assert_eq!(
        (3, 1),
        Cells::grid(&format(Layout::Split3, AspectRatio::Square1x1))
    );
    assert_eq!((2, 2), Cells::grid(&portrait(Layout::Grid2x2)));
    assert_eq!(
        (3, 3),
        Cells::grid(&format(Layout::Grid3x3, AspectRatio::Cinema21x9))
    );

    // Row by row from the top left, tiling the frame.
    let grid = portrait(Layout::Grid2x2);
    assert_eq!(Some(rect(0.0, 0.0, 0.5, 0.5)), Cells::rect(&grid, Some(0)));
    assert_eq!(Some(rect(0.5, 0.0, 0.5, 0.5)), Cells::rect(&grid, Some(1)));
    assert_eq!(Some(rect(0.0, 0.5, 0.5, 0.5)), Cells::rect(&grid, Some(2)));
    assert_eq!(Some(rect(0.5, 0.5, 0.5, 0.5)), Cells::rect(&grid, Some(3)));
    let split = Cells::rect(&portrait(Layout::Split3), Some(2)).unwrap();
    assert!((2.0 / 3.0 - split.top).abs() <= 1e-6);
    assert!((1.0 / 3.0 - split.height).abs() <= 1e-6);

    // The cell's size and corner in pixels: 9:16 FHD is 1080 × 1920.
    let frame = grid.output_size();
    assert_eq!(
        Size::new(540, 960),
        Cells::size(frame, Cells::rect(&grid, Some(3)))
    );
    assert_eq!(
        Point::new(540.0, 960.0),
        Cells::origin(frame, Cells::rect(&grid, Some(3)))
    );
    assert_eq!(frame, Cells::size(frame, None));
    assert_eq!(Some(3), Cells::at(&grid, frame, Point::new(800.0, 1500.0)));
}

#[test]
fn no_cell_is_the_whole_frame() {
    assert_eq!(None, Cells::rect(&portrait(Layout::Grid2x2), None));
    // A Single layout ignores the cell a clip keeps.
    assert_eq!(None, Cells::rect(&portrait(Layout::Single), Some(2)));
    assert_eq!(
        None,
        Cells::at(
            &portrait(Layout::Single),
            Size::new(1080, 1920),
            Point::new(1.0, 1.0)
        )
    );
}

#[test]
fn four_clips_fill_a_fresh_two_by_two() {
    let mut project = mosaic("Mosaic", portrait(Layout::Grid2x2));
    for i in 0..4 {
        project = AddToMosaic::new(clip(&format!("c{i}"), 5_000_000), format!("L{}", i + 2))
            .apply(&project)
            .unwrap();
    }

    let placed: Vec<(&str, &Clip)> = project
        .layers
        .iter()
        .flat_map(|l| l.clips.iter().map(move |c| (l.id.as_str(), &**c)))
        .collect();
    // One cell each, all from the start, cell 0 on the main layer and one layer per cell above.
    assert_eq!(
        vec![Some(0), Some(1), Some(2), Some(3)],
        placed.iter().map(|(_, c)| c.cell).collect::<Vec<_>>()
    );
    assert_eq!(
        vec![0, 0, 0, 0],
        placed.iter().map(|(_, c)| c.start_us).collect::<Vec<_>>()
    );
    assert_eq!(
        vec!["L1", "L3", "L4", "L5"],
        placed.iter().map(|(l, _)| *l).collect::<Vec<_>>()
    );

    // A fifth follows the first cell's clip.
    project = AddToMosaic::new(clip("c4", 2_000_000), "L9")
        .apply(&project)
        .unwrap();
    let fifth = project.layers[0].clips.last().unwrap();
    assert_eq!("c4", fifth.id);
    assert_eq!(Some(0), fifth.cell);
    assert_eq!(5_000_000, fifth.start_us);
}

#[test]
fn a_single_project_appends_to_the_main_layer() {
    let mut project = Project::new("p", "Single");
    project = AddToMosaic::new(clip("a", 3_000_000), "L2")
        .apply(&project)
        .unwrap();
    project = AddToMosaic::new(clip("b", 2_000_000), "L3")
        .apply(&project)
        .unwrap();
    assert_eq!(1, project.layers.len());
    let clips = &project.layers[0].clips;
    assert_eq!(
        vec![0, 3_000_000],
        clips.iter().map(|c| c.start_us).collect::<Vec<_>>()
    );
    assert_eq!(
        vec![None, None],
        clips.iter().map(|c| c.cell).collect::<Vec<_>>()
    );
}

#[test]
fn a_clip_moves_between_cells() {
    let mut project = mosaic("Mosaic", portrait(Layout::Split2));
    project = AddToMosaic::new(clip("a", 1_000_000), "L2")
        .apply(&project)
        .unwrap();
    project = SetCell::new("a", Some(1)).apply(&project).unwrap();
    assert_eq!(1, project.layers[0].clips.len());
    assert_eq!(Some(1), project.layers[0].clips[0].cell);
    project = SetCell::new("a", None).apply(&project).unwrap();
    assert_eq!(None, project.layers[0].clips[0].cell);
    assert!(SetCell::new("a", Some(2)).apply(&project).is_err());
}

#[test]
fn changing_the_layout_keeps_clips_where_possible() {
    let mut project = mosaic("Mosaic", portrait(Layout::Grid3x3));
    for i in 0..9 {
        project = AddToMosaic::new(clip(&format!("c{i}"), 1_000_000), format!("L{}", i + 2))
            .apply(&project)
            .unwrap();
    }

    let smaller = SetLayout::new(Layout::Grid2x2).apply(&project).unwrap();
    let cells: HashMap<&str, Option<i32>> = smaller
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .map(|c| (c.id.as_str(), c.cell))
        .collect();
    // The clips keep their numbers; cells 0 to 3 are where they were, the rest fold back.
    assert_eq!(
        (0..9).map(Some).collect::<Vec<_>>(),
        (0..9)
            .map(|i| cells[format!("c{i}").as_str()])
            .collect::<Vec<_>>()
    );
    assert_eq!(
        Cells::rect(&smaller.format, Some(1)),
        Cells::rect(&smaller.format, Some(5))
    );
    assert_eq!(
        Some(rect(0.5, 0.0, 0.5, 0.5)),
        Cells::rect(&smaller.format, Some(1))
    );

    // Back to 3×3: every clip is in its own cell again.
    let back = SetLayout::new(Layout::Grid3x3).apply(&smaller).unwrap();
    assert_eq!(project.layers, back.layers);
    assert_eq!(Layout::Grid3x3, back.format.layout);
}
