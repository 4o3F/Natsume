use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use snafu::Snafu;

use super::ContestComponent;
use crate::db::{PersistenceError, TransactionError};

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkstationLayout {
    pub(crate) areas: Vec<LayoutArea>,
    pub(crate) positions: Vec<SeatPosition>,
    pub(crate) device_groups: Vec<DeviceGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct LayoutArea {
    pub(crate) name: String,
    pub(crate) rows: u32,
    pub(crate) columns: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct SeatPosition {
    pub(crate) seat_id: String,
    pub(crate) area: String,
    pub(crate) row: u32,
    pub(crate) column: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, specta::Type)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeviceGroup {
    pub(crate) name: String,
    pub(crate) device_ids: Vec<String>,
}

#[derive(Debug, Snafu)]
pub(crate) enum LayoutError {
    #[snafu(display("workstation layout contains invalid or unknown objects"))]
    Invalid,
    #[snafu(display("workstation layout persistence failed"))]
    Persistence { source: PersistenceError },
}

impl From<PersistenceError> for LayoutError {
    fn from(source: PersistenceError) -> Self {
        Self::Persistence { source }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

impl WorkstationLayout {
    fn validate(
        &self,
        seats: &HashSet<String>,
        devices: &HashSet<String>,
    ) -> Result<(), LayoutError> {
        let mut areas = HashMap::new();
        for area in &self.areas {
            if !valid_name(&area.name)
                || area.rows == 0
                || area.columns == 0
                || areas.insert(area.name.as_str(), area).is_some()
            {
                return Err(LayoutError::Invalid);
            }
        }
        let mut placed = HashSet::new();
        let mut occupied = HashSet::new();
        for position in &self.positions {
            let Some(area) = areas.get(position.area.as_str()) else {
                return Err(LayoutError::Invalid);
            };
            if !seats.contains(&position.seat_id)
                || !placed.insert(&position.seat_id)
                || position.row == 0
                || position.row > area.rows
                || position.column == 0
                || position.column > area.columns
                || !occupied.insert((&position.area, position.row, position.column))
            {
                return Err(LayoutError::Invalid);
            }
        }
        let mut groups = HashSet::new();
        for group in &self.device_groups {
            if !valid_name(&group.name) || !groups.insert(&group.name) {
                return Err(LayoutError::Invalid);
            }
            let mut members = HashSet::new();
            for device in &group.device_ids {
                if !devices.contains(device) || !members.insert(device) {
                    return Err(LayoutError::Invalid);
                }
            }
        }
        Ok(())
    }
}

impl ContestComponent {
    pub(crate) async fn workstation_layout(&self) -> Result<WorkstationLayout, LayoutError> {
        self.database
            .read(super::db::read_workstation_layout)
            .await
            .map_err(TransactionError::into_error)
            .map_err(LayoutError::from)
    }

    pub(crate) async fn replace_workstation_layout(
        &self,
        layout: WorkstationLayout,
    ) -> Result<(), LayoutError> {
        self.database
            .write(move |transaction| {
                let (seats, devices) = super::db::layout_objects(transaction)?;
                layout.validate(&seats, &devices)?;
                super::db::write_workstation_layout(transaction, &layout)?;
                Ok(())
            })
            .await
            .map_err(TransactionError::into_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> WorkstationLayout {
        WorkstationLayout {
            areas: vec![LayoutArea {
                name: "Hall".into(),
                rows: 2,
                columns: 3,
            }],
            positions: vec![SeatPosition {
                seat_id: "seat".into(),
                area: "Hall".into(),
                row: 1,
                column: 2,
            }],
            device_groups: vec![
                DeviceGroup {
                    name: "A".into(),
                    device_ids: vec!["device".into()],
                },
                DeviceGroup {
                    name: "B".into(),
                    device_ids: vec!["device".into()],
                },
            ],
        }
    }

    fn validate(layout: &WorkstationLayout) -> Result<(), LayoutError> {
        layout.validate(
            &HashSet::from(["seat".into(), "seat2".into()]),
            &HashSet::from(["device".into()]),
        )
    }

    #[test]
    fn partial_positions_and_overlapping_groups_are_allowed() {
        assert!(validate(&fixture()).is_ok());
        assert!(validate(&WorkstationLayout::default()).is_ok());
    }

    #[test]
    fn rejects_empty_dimensions_and_invalid_names() {
        for name in ["", " Hall", "Hall ", "Hall\n"] {
            let mut layout = fixture();
            layout.areas[0].name = name.into();
            assert!(validate(&layout).is_err());
            layout = fixture();
            layout.device_groups[0].name = name.into();
            assert!(validate(&layout).is_err());
        }
        let mut layout = fixture();
        layout.areas[0].rows = 0;
        assert!(validate(&layout).is_err());
        layout = fixture();
        layout.areas[0].columns = 0;
        assert!(validate(&layout).is_err());
    }

    #[test]
    fn rejects_unknown_objects_and_out_of_bounds_positions() {
        let mut layout = fixture();
        layout.positions[0].seat_id = "missing".into();
        assert!(validate(&layout).is_err());
        layout = fixture();
        layout.positions[0].area = "missing".into();
        assert!(validate(&layout).is_err());
        for (row, column) in [(0, 1), (3, 1), (1, 0), (1, 4)] {
            layout = fixture();
            layout.positions[0].row = row;
            layout.positions[0].column = column;
            assert!(validate(&layout).is_err());
        }
        layout = fixture();
        layout.device_groups[0].device_ids.push("missing".into());
        assert!(validate(&layout).is_err());
    }

    #[test]
    fn rejects_duplicate_names_seats_cells_and_group_members() {
        let mut layout = fixture();
        layout.areas.push(layout.areas[0].clone());
        assert!(validate(&layout).is_err());
        layout = fixture();
        layout.positions.push(layout.positions[0].clone());
        assert!(validate(&layout).is_err());
        layout.positions[1].seat_id = "seat2".into();
        assert!(validate(&layout).is_err());
        layout = fixture();
        layout.device_groups.push(layout.device_groups[0].clone());
        assert!(validate(&layout).is_err());
        layout = fixture();
        layout.device_groups[0].device_ids.push("device".into());
        assert!(validate(&layout).is_err());
    }
}
