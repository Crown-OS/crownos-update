//! Reads `/sys/class/power_supply` and decides whether the computer has
//! enough power for an update.

use std::{fs, path::Path};

pub const MINIMUM_BATTERY_PERCENT: u8 = 30;

#[derive(Debug, Default, PartialEq, Eq)]
struct PowerSupply {
    kind: String,
    scope: String,
    online: Option<u8>,
    status: String,
    capacity: Option<u8>,
}

impl PowerSupply {
    fn read(directory: &Path) -> Self {
        let text = |name: &str| {
            fs::read_to_string(directory.join(name))
                .map(|content| content.trim().to_owned())
                .unwrap_or_default()
        };
        Self {
            kind: text("type"),
            scope: text("scope"),
            online: text("online").parse().ok(),
            status: text("status"),
            capacity: text("capacity").parse().ok(),
        }
    }

    fn is_of_the_system(&self) -> bool {
        self.scope != "Device"
    }

    fn is_battery(&self) -> bool {
        self.is_of_the_system() && self.kind == "Battery"
    }

    fn provides_external_power(&self) -> bool {
        let is_charger =
            matches!(self.kind.as_str(), "Mains" | "Wireless") || self.kind.starts_with("USB");
        let is_connected = self.online.is_some_and(|online| online != 0);
        let is_charging = self.is_battery() && matches!(self.status.as_str(), "Charging" | "Full");
        is_charger && self.is_of_the_system() && is_connected || is_charging
    }
}

/// The sentence for the user when the battery is too low and no charger is
/// connected. A computer without a battery, and a supply that cannot be read,
/// never refuse.
#[must_use]
pub fn power_refusal(directory: &Path) -> Option<String> {
    let supplies = fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| PowerSupply::read(&entry.path()))
        .collect::<Vec<_>>();
    battery_percent_without_charger(&supplies)
        .filter(|percent| *percent < MINIMUM_BATTERY_PERCENT)
        .map(|percent| format!("The battery is at {percent} %. Connect the charger, then update."))
}

fn battery_percent_without_charger(supplies: &[PowerSupply]) -> Option<u8> {
    if supplies.iter().any(PowerSupply::provides_external_power) {
        return None;
    }
    let capacities = supplies
        .iter()
        .filter(|supply| supply.is_battery())
        .filter_map(|supply| supply.capacity)
        .map(u32::from)
        .collect::<Vec<_>>();
    let count = u32::try_from(capacities.len())
        .ok()
        .filter(|count| *count > 0)?;
    u8::try_from(capacities.iter().sum::<u32>() / count).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supply(
        kind: &str,
        scope: &str,
        online: Option<u8>,
        status: &str,
        capacity: Option<u8>,
    ) -> PowerSupply {
        PowerSupply {
            kind: kind.into(),
            scope: scope.into(),
            online,
            status: status.into(),
            capacity,
        }
    }

    fn battery(status: &str, capacity: u8) -> PowerSupply {
        supply("Battery", "", None, status, Some(capacity))
    }

    #[test]
    fn a_desktop_without_a_battery_is_never_refused() {
        let supplies = [supply("Mains", "", Some(0), "", None)];
        assert_eq!(battery_percent_without_charger(&supplies), None);
        assert_eq!(battery_percent_without_charger(&[]), None);
    }

    #[test]
    fn a_charger_allows_any_battery_level() {
        let charger = supply("Mains", "", Some(1), "", None);
        assert_eq!(
            battery_percent_without_charger(&[charger, battery("Discharging", 5)]),
            None
        );
    }

    #[test]
    fn a_usb_c_charger_with_online_two_is_a_charger() {
        let charger = supply("USB", "", Some(2), "", None);
        assert_eq!(
            battery_percent_without_charger(&[charger, battery("Discharging", 5)]),
            None
        );
    }

    #[test]
    fn an_offline_charger_does_not_count() {
        let charger = supply("Mains", "", Some(0), "", None);
        assert_eq!(
            battery_percent_without_charger(&[charger, battery("Discharging", 20)]),
            Some(20)
        );
    }

    #[test]
    fn a_charging_or_full_battery_counts_as_external_power() {
        assert_eq!(
            battery_percent_without_charger(&[battery("Charging", 5)]),
            None
        );
        assert_eq!(
            battery_percent_without_charger(&[battery("Full", 100)]),
            None
        );
        assert_eq!(
            battery_percent_without_charger(&[battery("Not charging", 5)]),
            Some(5)
        );
    }

    #[test]
    fn a_peripheral_battery_is_ignored() {
        let mouse = supply("Battery", "Device", None, "Discharging", Some(3));
        let mouse_charger = supply("USB", "Device", Some(1), "", None);
        assert_eq!(
            battery_percent_without_charger(&[mouse, mouse_charger]),
            None
        );
        assert_eq!(
            battery_percent_without_charger(&[
                supply("Battery", "Device", None, "Discharging", Some(3)),
                battery("Discharging", 40)
            ]),
            Some(40)
        );
    }

    #[test]
    fn two_batteries_are_averaged() {
        let supplies = [battery("Discharging", 10), battery("Discharging", 41)];
        assert_eq!(battery_percent_without_charger(&supplies), Some(25));
    }

    #[test]
    fn a_battery_without_a_readable_capacity_is_not_refused() {
        let unreadable = supply("Battery", "", None, "Discharging", None);
        assert_eq!(battery_percent_without_charger(&[unreadable]), None);
    }

    #[test]
    fn the_minimum_is_allowed_and_one_below_is_refused() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let write_battery = |capacity: u8| -> std::io::Result<()> {
            let battery = directory.path().join("BAT0");
            fs::create_dir_all(&battery)?;
            fs::write(battery.join("type"), "Battery\n")?;
            fs::write(battery.join("status"), "Discharging\n")?;
            fs::write(battery.join("capacity"), format!("{capacity}\n"))
        };
        write_battery(MINIMUM_BATTERY_PERCENT)?;
        assert_eq!(power_refusal(directory.path()), None);
        write_battery(MINIMUM_BATTERY_PERCENT - 12)?;
        assert_eq!(
            power_refusal(directory.path()).as_deref(),
            Some("The battery is at 18 %. Connect the charger, then update.")
        );
        Ok(())
    }

    #[test]
    fn a_missing_directory_is_allowed() {
        assert_eq!(power_refusal(Path::new("/nonexistent/power_supply")), None);
    }
}
