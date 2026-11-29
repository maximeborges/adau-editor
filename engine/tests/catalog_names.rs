use sigma100::catalog_names::CELL_NAMES;

// Algs SigmaStudio 4.7 never places from the toolbox, so ADICtrls gives them no TreeToolBoxAtt:
// no toolbox cell's RequiredAlgIntf names their interface (IGPIOmuxAlg / ISPIPar2).
const UNHOSTED: &[&str] = &["GPIOmuxAlg", "GPIOmux_st_Alg", "SPIParam21940"];

#[test]
fn every_cell_has_harvested_metadata() {
    // A cell whose friendly name equals its class name AND has no tree got nothing from ADICtrls
    // (some, e.g. "Deemphasis", legitimately share the class name but do have a tree).
    for (class, n) in CELL_NAMES {
        assert!(n.friendly != *class || n.tree != "Uncategorized", "{class}: no metadata harvested");
    }
}

#[test]
fn only_obsolete_or_unhosted_cells_lack_a_toolbox_path() {
    for (class, n) in CELL_NAMES {
        if n.tree == "Uncategorized" {
            assert!(n.obsolete || UNHOSTED.contains(class), "{class}: no toolbox path");
        }
    }
}

#[test]
fn slayer_renamed_cells_are_recovered() {
    let get = |c: &str| &CELL_NAMES.iter().find(|(n, _)| *n == c).unwrap().1;
    assert_eq!(get("DynamicsMixer1940Alg").tree, "Dynamic Mixers.Dual Graph");
    assert_eq!(get("SingleCtrlMixer1940").pins_out, &["Mixed Output"]);
    assert_eq!(get("TwoChanXMixer1940Alg").friendly, "2 Channel X Mixer");
}
