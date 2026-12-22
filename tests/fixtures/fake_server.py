"""A stand-in for a model server: it prints lines and sleeps. It loads no model."""

import argparse
import os
import signal
import sys
import time


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--pid-file", help="write my PID here")
    parser.add_argument("--ignore-term", action="store_true", help="do not stop on SIGTERM")
    parser.add_argument("--lines", type=int, default=1, help="how many lines to print")
    parser.add_argument("--exit-code", type=int, help="exit with this code after printing")
    args = parser.parse_args()

    if args.ignore_term:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
    if args.pid_file:
        with open(args.pid_file, "w") as handle:
            handle.write(str(os.getpid()))
    for number in range(args.lines):
        print(f"ready on 127.0.0.1:0 line {number}", flush=True)
    if args.exit_code is not None:
        return args.exit_code
    while True:
        time.sleep(0.2)


if __name__ == "__main__":
    sys.exit(main())
