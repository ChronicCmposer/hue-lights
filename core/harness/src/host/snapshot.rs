use std::collections::BTreeMap;

use hue_harness::StoreState;
use libhue::{
    ColorState, ColorTemperatureState, DimmingState, GroupView, HueError, LightResource,
};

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
        let state = state_segment(
            light.on().on(),
            light.dimming(),
            light.color(),
            light.color_temperature(),
        );
        lines.push(format!(
            "- id={} name={}{}",
            light.id(),
            quoted_name(light.metadata().name()),
            state
        ));
    }
    lines.push("Groups:".to_owned());
    let light_names: BTreeMap<&str, &str> = lights
        .iter()
        .map(|light| (light.id().as_str(), light.metadata().name()))
        .collect();
    let mut sorted_groups: Vec<&GroupView> = groups.iter().collect();
    sorted_groups.sort_by(|left, right| {
        left.name()
            .cmp(right.name())
            .then_with(|| left.id().as_str().cmp(right.id().as_str()))
    });
    for group in sorted_groups {
        let mut members: Vec<(&str, Option<&str>)> = group
            .child_light_ids()
            .iter()
            .map(|id| {
                (
                    id.as_str(),
                    light_names.get(id.as_str()).copied(),
                )
            })
            .collect();
        members.sort_by(|left, right| {
            let left_name = left.1.unwrap_or("");
            let right_name = right.1.unwrap_or("");
            left_name
                .cmp(right_name)
                .then_with(|| left.0.cmp(right.0))
        });
        let member_text = members
            .iter()
            .map(|(id, name)| match name {
                Some(name) => format!("{id} {}", quoted_name(name)),
                None => (*id).to_owned(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let state = match group.grouped_light() {
            Some(grouped_light) => state_segment(
                grouped_light.on().on(),
                grouped_light.dimming(),
                grouped_light.color(),
                grouped_light.color_temperature(),
            ),
            None => " on=unknown".to_owned(),
        };
        lines.push(format!(
            "- id={} name={} kind={} members=[{}]{}",
            group.id(),
            quoted_name(group.name()),
            group.kind().as_str(),
            member_text,
            state
        ));
    }
    lines.join("\n")
}

pub fn snapshot_from_state(state: &StoreState) -> Result<String, HueError> {
    let lights = state.lights()?;
    let groups = state.groups()?;
    Ok(build_snapshot(&lights, &groups))
}

fn state_segment(
    on: bool,
    dimming: Option<&DimmingState>,
    color: Option<&ColorState>,
    temperature: Option<&ColorTemperatureState>,
) -> String {
    let mut text = String::new();
    text.push_str(if on { " on=on" } else { " on=off" });
    if let Some(dimming) = dimming {
        text.push_str(&format!(" brightness={}%", dimming.brightness()));
    }
    if let Some(color) = color {
        text.push_str(&format!(
            " color=xy({},{})",
            color.xy().x(),
            color.xy().y()
        ));
    } else if let Some(mirek) = temperature.and_then(ColorTemperatureState::mirek) {
        text.push_str(&format!(" color=mired({mirek})"));
    }
    text
}

fn quoted_name(name: &str) -> String {
    match serde_json::to_string(name) {
        Ok(text) => text,
        Err(_) => String::from("\"\""),
    }
}
