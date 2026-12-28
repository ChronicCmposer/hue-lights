use hue_harness_core::StoreState;
use libhue::{GroupView, HueError, LightResource};

pub fn build_snapshot(lights: &[LightResource], groups: &[GroupView]) -> String {
    let mut lines = Vec::new();
    lines.push("Lights:".to_owned());
    let mut sorted_lights: Vec<&LightResource> = lights.iter().collect();
    sorted_lights.sort_by(|left, right| {
        left.metadata()
            .name()
            .cmp(right.metadata().name())
            .then_with(|| left.id().as_str().cmp(right.id().as_str()))
    });
    for light in sorted_lights {
        lines.push(format!(
            "- id={} name={}",
            light.id(),
            quoted_name(light.metadata().name())
        ));
    }
    lines.push("Groups:".to_owned());
    let mut sorted_groups: Vec<&GroupView> = groups.iter().collect();
    sorted_groups.sort_by(|left, right| {
        left.name()
            .cmp(right.name())
            .then_with(|| left.id().as_str().cmp(right.id().as_str()))
    });
    for group in sorted_groups {
        lines.push(format!(
            "- id={} name={}",
            group.id(),
            quoted_name(group.name())
        ));
    }
    lines.join("\n")
}

pub fn snapshot_from_state(state: &StoreState) -> Result<String, HueError> {
    let lights = state.lights()?;
    let groups = state.groups()?;
    Ok(build_snapshot(&lights, &groups))
}

fn quoted_name(name: &str) -> String {
    match serde_json::to_string(name) {
        Ok(text) => text,
        Err(_) => String::from("\"\""),
    }
}
