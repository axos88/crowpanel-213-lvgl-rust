/*
 * Elecrow CrowPanel ESP32-S3 2.13" e-paper board.
 * Step 1: bring up Zephyr, handle all GPIO inputs, and emit a heartbeat
 * over UART0 (the CH340 USB bridge) so operation can be verified from the host.
 *
 * Inputs (see app.overlay) — all discrete active-low gpio-keys:
 *   MENU (GPIO2), EXIT/back (GPIO1),
 *   rotary dial: UP (GPIO6), DOWN (GPIO4), CONF/center (GPIO5)
 * Output:
 *   Power LED (GPIO19) blinks every 250 ms as a liveness indicator.
 */

#include <zephyr/kernel.h>
#include <zephyr/device.h>
#include <zephyr/drivers/gpio.h>
#include <zephyr/drivers/hwinfo.h>
#include <zephyr/input/input.h>
#include <zephyr/dt-bindings/input/input-event-codes.h>
#include <zephyr/logging/log.h>

LOG_MODULE_REGISTER(eink, LOG_LEVEL_INF);

#define LED_BOOT_ON_MS 2000
#define LED_BLINK_MS   250
#define HEARTBEAT_MS   5000

/* Power LED (active-high) used as a visible liveness indicator. */
static const struct gpio_dt_spec led = GPIO_DT_SPEC_GET(DT_ALIAS(led0), gpios);

/* Human-readable name for a key code coming from the input subsystem. */
static const char *key_name(uint16_t code)
{
	switch (code) {
	case INPUT_KEY_MENU:  return "MENU";
	case INPUT_KEY_BACK:  return "EXIT/back";
	case INPUT_KEY_UP:    return "DIAL_UP";
	case INPUT_KEY_DOWN:  return "DIAL_DOWN";
	case INPUT_KEY_ENTER: return "DIAL_CONF";
	case INPUT_KEY_0:     return "BOOT";  /* GPIO0 strapping pin, from board dts */
	default:              return "KEY";
	}
}

/*
 * Central input handler for every gpio-keys event. This runs in the system
 * workqueue context, so it stays deliberately light: a single printk (which is
 * synchronous and low-stack) and nothing that can block.
 */
static void input_cb(struct input_event *evt, void *user_data)
{
	ARG_UNUSED(user_data);

	if (evt->type == INPUT_EV_KEY) {
		printk("INPUT %-10s code=%u %s\n",
		       key_name(evt->code), evt->code,
		       evt->value ? "PRESSED" : "released");
	} else {
		printk("INPUT type=%u code=%u value=%d\n",
		       evt->type, evt->code, evt->value);
	}
}
INPUT_CALLBACK_DEFINE(NULL, input_cb, NULL);

/* Report why the SoC last reset — key for diagnosing intermittent reboots. */
static void log_reset_cause(void)
{
	uint32_t cause = 0;

	if (hwinfo_get_reset_cause(&cause) != 0) {
		LOG_INF("reset cause: <unavailable>");
		return;
	}
	hwinfo_clear_reset_cause();

	LOG_INF("reset cause: 0x%08x%s%s%s%s%s%s%s", cause,
		(cause & RESET_POR)         ? " POWER_ON"  : "",
		(cause & RESET_PIN)         ? " PIN"       : "",
		(cause & RESET_BROWNOUT)    ? " BROWNOUT"  : "",
		(cause & RESET_SOFTWARE)    ? " SOFTWARE"  : "",
		(cause & RESET_WATCHDOG)    ? " WATCHDOG"  : "",
		(cause & RESET_CPU_LOCKUP)  ? " CPU_LOCKUP": "",
		(cause == 0)                ? " (none/unknown)" : "");
}

int main(void)
{
	LOG_INF("=== CrowPanel ESP32-S3 2.13\" e-paper : Zephyr bring-up ===");
	LOG_INF("Board: %s", CONFIG_BOARD_TARGET);
	log_reset_cause();

	bool led_ok = device_is_ready(led.port);
	if (!led_ok) {
		LOG_ERR("LED GPIO device not ready");
	} else {
		/* Boot indicator: hold the LED solid ON for 2 s before blinking.
		 * If you see this solid flash reappear, the board just reset.
		 */
		gpio_pin_configure_dt(&led, GPIO_OUTPUT_ACTIVE);
		LOG_INF("Power LED (GPIO19) solid ON for %d ms (boot indicator)...",
			LED_BOOT_ON_MS);
		k_sleep(K_MSEC(LED_BOOT_ON_MS));
		gpio_pin_set_dt(&led, 0);
		LOG_INF("Boot indicator done; LED now blinks every %d ms", LED_BLINK_MS);
	}

	LOG_INF("Inputs: MENU, EXIT, dial UP/DOWN/CONF (each logged on press)");
	LOG_INF("Heartbeat PING/PONG every %d ms. Press the buttons / turn the dial.",
		HEARTBEAT_MS);

	const uint32_t ticks_per_beat = HEARTBEAT_MS / LED_BLINK_MS;
	uint32_t ticks = 0;
	bool ping = true;

	while (1) {
		if (led.port) {
			gpio_pin_toggle_dt(&led);
		}

		if ((ticks % ticks_per_beat) == 0) {
			printk("HEARTBEAT %-4s (uptime %llu ms)\n",
			       ping ? "PING" : "PONG", k_uptime_get());
			ping = !ping;
		}

		ticks++;
		k_sleep(K_MSEC(LED_BLINK_MS));
	}

	return 0;
}
