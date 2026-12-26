# celmux-plugin-autotasks

Scheduled automation for the SIM cards and lines Celmux manages.

## What it does

- Run a task once at a chosen date and time, or repeat it from a chosen start
  time every minute, hour, day, week, month, quarter, or a custom number of
  minutes/hours/days/weeks/months.
- Bound a recurring task with an optional end time and maximum run count;
  preview the next run before saving.
- Skip a missed minute or run the missed occurrence once as a catch-up.
- Delete a one-time task automatically after its scheduled run reaches a final
  result, unless that option is turned off.
- Prepare a target card before an SMS or call: switch to the chosen eSIM when
  needed, leave 1-card N-standby when required, and bring the line up as VoWiFi,
  VoLTE or cellular.
- Before an SMS or call starts, verify the target card is still the one the
  task was saved for: an eUICC must have the same EID and still list the target
  Profile; an ordinary SIM has no EID and must still carry the same ICCID. A
  replaced card fails immediately without retrying and without touching the line.
- Read a device's card from the task form: an ordinary SIM offers its ICCID, an
  eUICC offers its Profile list.
- Send SMS, place a silent call for a chosen duration, send a notification
  through Celmux's configured channels, or restart Celmux.
- Retry a failed task with exponential backoff up to the configured count, and
  keep the latest 200 execution records in the History tab.

```
Celmux plugin center ──page/config──> celmux-plugin-autotasks ──plugin API──> Celmux
                                            │
                                            ├── data/tasks.json
                                            └── data/history.json
```

## Requirements

- A Celmux installation whose plugin center grants `lines_read`,
  `devices_read`, `calls_control`, `sms_send`, `lines_control`,
  `system_control` and `notify` to plugins.
- Release builds cover Linux `aarch64` and `x86_64` (static musl) and Windows
  `x86_64` (`win_amd64` zip); Celmux's plugin catalog picks the asset matching
  its own platform.
- For notifications, notification channels configured in Celmux.

## Setup

Install the plugin from Celmux, enable it, grant the permissions it requests,
then open its page to add tasks.

## License

PolyForm Noncommercial 1.0.0
