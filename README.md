# celmux-plugin-autotasks

Cron-scheduled automation for the SIM cards and lines Celmux manages.

## What it does

- Run scheduled tasks on a cron expression.
- Prepare a target eSIM before the task: switch to it when needed, handle a
  card in N-standby, and bring its line up as VoWiFi, VoLTE or cellular.
- Send SMS, place a silent call for a chosen duration, send a notification
  through Celmux's configured channels, or restart Celmux.
- Retry a failed task as many times as configured.
- Keep an eSIM record per card: activation and expiry dates, renewal date,
  plan and price, LPA activation code, and expiry reminders.

```
Celmux plugin center ──page/config──> celmux-plugin-autotasks ──plugin API──> Celmux
                                            │
                                            └── data/tasks.json / data/esims.json
```

## Requirements

- A Celmux installation whose plugin center grants `lines_read`,
  `devices_read`, `calls_control`, `sms_send`, `lines_control`,
  `system_control` and `notify` to plugins.
- For notifications, notification channels configured in Celmux.

## Setup

Install the plugin from Celmux, enable it, grant the permissions it requests,
then open its page to add tasks and eSIM records.

## License

PolyForm Noncommercial 1.0.0
