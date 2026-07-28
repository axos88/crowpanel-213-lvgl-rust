#!/usr/bin/env python3
"""Stream the CrowPanel debug UART to stdout.

By default this runs until interrupted (Ctrl-C) and does NOT touch the board's
reset lines. Before opening the port it waits until no other process holds it,
so it never steps on a flash in progress. Pass --reset to pulse a reset at
start, and --seconds N to auto-exit after N seconds (for scripted captures).

Usage:
  serial_monitor.py [--reset] [--seconds N] [--no-wait] [--port PORT] [--baud BAUD]

Examples:
  serial_monitor.py                       # wait for port, then stream forever (Ctrl-C to stop)
  serial_monitor.py --reset               # reset the board, then stream forever
  serial_monitor.py --reset --seconds 9   # reset, capture 9s, exit
  serial_monitor.py --no-wait             # open immediately, don't wait if busy
"""
import argparse
import glob
import os
import sys
import time
import serial


def port_holders(dev):
    """Return PIDs (other than us) that currently have `dev` open, via /proc.

    Used instead of lsof/fuser (not installed here). A flash in progress shows
    up as esptool holding the port, so we can wait for it to finish.
    """
    target = os.path.realpath(dev)
    me = os.getpid()
    holders = set()
    for fdpath in glob.glob("/proc/[0-9]*/fd/*"):
        try:
            if os.path.realpath(fdpath) == target:
                pid = int(fdpath.split("/", 3)[2])
                if pid != me:
                    holders.add(pid)
        except (OSError, ValueError):
            continue
    return sorted(holders)


def wait_for_port(dev):
    """Block until no other process holds `dev` (e.g. a flash has finished)."""
    announced = False
    while True:
        holders = port_holders(dev)
        if not holders:
            if announced:
                print(f"# {dev} free; opening.", file=sys.stderr, flush=True)
            return
        if not announced:
            print(f"# {dev} busy (PIDs {holders}); waiting for it to free "
                  f"(e.g. a flash in progress)...", file=sys.stderr, flush=True)
            announced = True
        time.sleep(0.3)


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--reset", action="store_true",
                    help="pulse the board reset (EN via RTS) at startup")
    ap.add_argument("--seconds", "-t", type=float, default=None,
                    help="exit after N seconds (default: run until Ctrl-C)")
    ap.add_argument("--no-wait", action="store_true",
                    help="open immediately instead of waiting for a busy port")
    ap.add_argument("--port", default="/dev/ttyUSB0")
    ap.add_argument("--baud", type=int, default=115200)
    args = ap.parse_args()

    if not args.no_wait:
        wait_for_port(args.port)

    ser = serial.Serial(args.port, args.baud, timeout=0.2)

    if args.reset:
        # Classic ESP auto-reset into normal run mode (EN=RTS, IO0=DTR):
        # hold IO0 high (normal boot) and pulse EN low->high to reset the SoC.
        ser.setDTR(False)      # IO0 high -> normal boot (not download)
        ser.setRTS(True)       # EN low  -> hold in reset
        time.sleep(0.1)
        ser.setRTS(False)      # EN high -> release, chip runs
        ser.reset_input_buffer()

    deadline = None if args.seconds is None else time.time() + args.seconds
    try:
        while deadline is None or time.time() < deadline:
            data = ser.read(4096)
            if data:
                sys.stdout.buffer.write(data)
                sys.stdout.buffer.flush()
    except KeyboardInterrupt:
        pass
    finally:
        ser.close()


if __name__ == "__main__":
    main()
