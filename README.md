# celmux-plugin-autotasks

Scheduled automation for the SIM cards and lines Celmux manages.

## What it does

- Run a task once at a chosen date and time, or repeat it from a chosen start
  time every day, week, month, quarter, or a custom number of days/weeks/months.
- Prepare a target card before an SMS or call: switch to the chosen eSIM when
  needed, leave 1-card N-standby when required, and bring the line up as VoWiFi,
  VoLTE or cellular.
- Read a device's card from the task form: an ordinary SIM offers its ICCID, an
  eUICC offers its Profile list.
- Send SMS, place a silent call for a chosen duration, send a notification
  through Celmux's configured channels, or restart Celmux.
- Retry a failed task as many times as configured.

```
Celmux plugin center ──page/config──> celmux-plugin-autotasks ──plugin API──> Celmux
                                            │
                                            └── data/tasks.json
```

## Requirements

- A Celmux installation whose plugin center grants `lines_read`,
  `devices_read`, `calls_control`, `sms_send`, `lines_control`,
  `system_control` and `notify` to plugins.
- For notifications, notification channels configured in Celmux.

## Setup

Install the plugin from Celmux, enable it, grant the permissions it requests,
then open its page to add tasks.

## License

PolyForm Noncommercial 1.0.0
