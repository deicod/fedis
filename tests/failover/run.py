"""Orchestrate independent guest lifetimes and timestamp their serial markers."""

import hashlib
import os
import socket
import subprocess
import time
from contextlib import ExitStack
from pathlib import Path
from queue import Queue
from threading import Thread

events = Queue()


def watch(name, process):
    for line in process.stdout:
        line = line.strip()
        print(name, line, flush=True)
        if line.startswith("EVENT "):
            events.put((name, line[6:], time.monotonic()))
    events.put((name, "exit", time.monotonic()))


def expect(name, event, timeout=60):
    source, message, stamp = events.get(timeout=timeout)
    if source != name or message.split()[0] != event:
        raise RuntimeError(f"expected {name} {event}, got {source} {message}")
    print(f"{event} +{stamp - start:.3f}s")
    return message.split()[1:], stamp


def signal(process, message):
    process.stdin.write(message + "\n")
    process.stdin.flush()


def boot(stack, name, *links):
    network = []
    mac = {"primary": 1, "standby": 2, "spare": 3}[name]
    for index, link in enumerate(links):
        network.extend(
            [
                "-netdev",
                f"socket,id=n{index},fd={link.fileno()}",
                "-device",
                f"virtio-net-pci,netdev=n{index},mac=52:54:00:00:0{mac}:0{index}",
            ]
        )
    process = subprocess.Popen(
        [
            "qemu-system-x86_64",
            "-accel",
            "kvm",
            "-cpu",
            "host",
            "-smp",
            "2",
            "-m",
            "2048",
            "-display",
            "none",
            "-serial",
            "stdio",
            "-monitor",
            "none",
            "-no-reboot",
            "-kernel",
            os.getenv("KERNEL", "/boot/vmlinuz-linux"),
            "-initrd",
            "initrd",
            "-append",
            f"console=ttyS0 quiet panic=1 MODE={name}",
            "-drive",
            f"file={name},format=raw,if=virtio",
            "-drive",
            "file=media,format=raw,if=virtio,readonly=on",
            *network,
        ],
        pass_fds=[link.fileno() for link in links],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    stack.callback(process.wait)
    stack.callback(process.kill)
    Thread(target=watch, args=(name, process), daemon=True).start()
    return process


with ExitStack() as stack:
    a, b, c, d = [stack.enter_context(s) for _ in range(2) for s in socket.socketpair()]
    start = time.monotonic()
    primary = boot(stack, "primary", a)
    expect("primary", "stream")
    standby = boot(stack, "standby", b, c)
    expect("standby", "following")
    signal(primary, "following")
    (point, digest), _ = expect("primary", "ack")
    if digest != hashlib.sha256(Path("media").read_bytes()).hexdigest():
        raise RuntimeError("wrong media")
    start = time.monotonic()
    primary.kill()
    if primary.wait(timeout=5) != -9:
        raise RuntimeError("primary not fenced")
    expect("primary", "exit")
    a.close()
    signal(standby, f"{point} {digest}")
    expect("standby", "promoted")
    boot(stack, "spare", d)
    expect("spare", "following")
    signal(standby, "following")
    expect("standby", "verified")
    _, read = expect("standby", "read")
    _, write = expect("standby", "write")
    _, drained = expect("standby", "drained")
    print(
        f"loss 0 through {point}, read {read - start:.3f}s, write {write - start:.3f}s, drain {drained - write:.3f}s"
    )
    if write - start > 900:
        raise RuntimeError("missed recovery target")
