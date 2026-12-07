"""Work a process does over an interval, independent of CPU frequency.

usage: rusage.py <pid> <seconds>

Reads proc_pid_rusage (RUSAGE_INFO_V4) before and after the interval and
prints instructions and cycles retired per second, plus CPU time as a
percentage of one core, and the billed energy per second (nanojoules) when
the system reports any. On Apple silicon, %CPU changes with the core type and
frequency macOS picks; instructions do not, so compare those.
"""

import ctypes
import sys
import time

FIELDS = [
    "user_time", "system_time", "pkg_idle_wkups", "interrupt_wkups", "pageins",
    "wired_size", "resident_size", "phys_footprint", "proc_start_abstime",
    "proc_exit_abstime", "child_user_time", "child_system_time",
    "child_pkg_idle_wkups", "child_interrupt_wkups", "child_pageins",
    "child_elapsed_abstime", "diskio_bytesread", "diskio_byteswritten",
    "cpu_time_qos_default", "cpu_time_qos_maintenance", "cpu_time_qos_background",
    "cpu_time_qos_utility", "cpu_time_qos_legacy", "cpu_time_qos_user_initiated",
    "cpu_time_qos_user_interactive", "billed_system_time", "serviced_system_time",
    "logical_writes", "lifetime_max_phys_footprint", "instructions", "cycles",
    "billed_energy", "serviced_energy", "interval_max_phys_footprint", "runnable_time",
]


class RusageV4(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [(f, ctypes.c_uint64) for f in FIELDS]


class Timebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib")


def read(pid: int) -> RusageV4:
    info = RusageV4()
    if libc.proc_pid_rusage(pid, 4, ctypes.byref(info)) != 0:
        raise SystemExit(f"proc_pid_rusage failed for pid {pid}")
    return info


def main() -> None:
    pid, seconds = int(sys.argv[1]), float(sys.argv[2])
    tb = Timebase()
    libc.mach_timebase_info(ctypes.byref(tb))
    a = read(pid)
    t0 = time.monotonic()
    time.sleep(seconds)
    b = read(pid)
    dt = time.monotonic() - t0
    ns = ((b.user_time - a.user_time) + (b.system_time - a.system_time)) * tb.numer / tb.denom
    line = (
        f"ginstr_s={(b.instructions - a.instructions) / dt / 1e9:.3f} "
        f"gcycles_s={(b.cycles - a.cycles) / dt / 1e9:.3f} "
        f"cpu={ns / 1e9 / dt * 100:.1f}"
    )
    energy = b.billed_energy - a.billed_energy
    if energy:
        line += f" nj_s={energy / dt:.0f}"
    print(line)


if __name__ == "__main__":
    main()
