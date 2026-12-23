#!/usr/bin/env python3
"""Run a test command where only this machine is reachable, and fail it if it
tried to reach anything else.

    scripts/loopback-only.py npx jest --ci

Tests used to call the production API with fake keys on every CI run (#488).
They passed, because they expected an error and got one. Blocking the network
would not have shown it: a refused connection is an error too, and so is one
to a proxy that refuses (which the proxy tests also have to unset). So this
records the attempts and fails on any, whatever the tests reported.

The command runs in its own network namespace. Loopback works as usual, on
IPv4 and IPv6. Everything else is routed to a TUN device that this script
reads, so nothing leaves the machine:

  - a DNS lookup counts as an attempt, and is answered with NXDOMAIN so that
    the caller fails at once. Names under `.invalid` do not count: they are
    reserved (RFC 6761) and tests use them because they cannot resolve;
  - so does any other packet to a unicast address, which gets no answer.
    Multicast and IPv6 link-local packets are ignored: the kernel sends some
    itself.

A process the command leaves running stays cut off, but what it tries after the
command has ended is not reported.

Exit status: the command's own if it made no attempt or failed anyway,
otherwise 1; 125 if the namespace could not be set up (the command is not run),
127 if the command could not be started.

Install dependencies before, outside this script. The command keeps its user,
directory, standard streams and environment, except that the proxy variables
(HTTP_PROXY and the like) are removed: a proxy on this machine would take the
connections, and they would not be seen here.

Linux only. Needs iproute2, /dev/net/tun and unprivileged user namespaces,
which Ubuntu 24.04 and later restrict:

    sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0
"""
from __future__ import annotations

import ctypes
import fcntl
import ipaddress
import os
import select
import signal
import socket
import struct
import subprocess
import sys
import tempfile

CLONE_NEWNS = 0x00020000
CLONE_NEWUSER = 0x10000000
CLONE_NEWNET = 0x40000000
TUNSETIFF = 0x400454CA
IFF_TUN_NO_PI = 0x0001 | 0x1000

DEVICE = "outside"
NAMESERVER = "192.0.2.53"
PROTOCOLS = {1: "ICMP", 6: "TCP", 17: "UDP", 58: "ICMPv6"}


def unshare(flags: int) -> None:
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.unshare(flags) != 0:
        err = ctypes.get_errno()
        raise OSError(err, "unshare: " + os.strerror(err))


def write(path: str, text: str) -> None:
    with open(path, "w") as f:
        f.write(text)


def run(*command: str) -> None:
    done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, universal_newlines=True)
    if done.returncode != 0:
        raise OSError("`%s` failed: %s" % (" ".join(command), done.stdout.strip()))


def bind_file(text: str, target: str) -> None:
    """Show `text` as the contents of `target`, in this mount namespace only."""
    with tempfile.NamedTemporaryFile("w") as f:
        f.write(text)
        f.flush()
        os.chmod(f.name, 0o644)
        run("mount", "--bind", f.name, os.path.realpath(target))


def isolate(uid: int, gid: int) -> int:
    """Move this process into the namespaces; returns the TUN device's fd."""
    unshare(CLONE_NEWUSER | CLONE_NEWNET | CLONE_NEWNS)
    write("/proc/self/setgroups", "deny")
    write("/proc/self/uid_map", "0 %d 1" % uid)
    write("/proc/self/gid_map", "0 %d 1" % gid)

    tun = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
    fcntl.ioctl(tun, TUNSETIFF, struct.pack("16sH22x", DEVICE.encode(), IFF_TUN_NO_PI))
    run("ip", "link", "set", "lo", "up")
    run("ip", "addr", "add", "192.0.2.1/32", "dev", DEVICE)
    run("ip", "link", "set", DEVICE, "up")
    run("ip", "route", "add", "default", "dev", DEVICE)
    if os.path.exists("/proc/net/if_inet6"):  # the kernel has IPv6
        run("ip", "-6", "addr", "add", "2001:db8::1/128", "dev", DEVICE, "nodad")
        run("ip", "-6", "route", "add", "default", "dev", DEVICE)

    # Lookups must be DNS packets: a resolver daemon reached over loopback or
    # a unix socket would make them from outside the namespace.
    run("mount", "--make-rprivate", "/")
    # `search .`: or the machine's own domain is appended to names.
    bind_file("nameserver %s\nsearch .\n" % NAMESERVER, "/etc/resolv.conf")
    # Gradle and others look up the machine's own name.
    with open("/etc/hosts") as f:
        bind_file("%s\n127.0.1.1 %s\n" % (f.read(), socket.gethostname()), "/etc/hosts")
    bind_file("hosts: files dns\n", "/etc/nsswitch.conf")
    return tun


def start(command: list[str], uid: int, gid: int) -> int:
    """Start the command as the original user; returns its pid."""
    sys.stdout.flush()
    sys.stderr.flush()
    pid = os.fork()
    if pid:
        return pid
    status = 125
    try:
        # Root in the namespace maps back to the caller's own ids.
        unshare(CLONE_NEWUSER)
        write("/proc/self/uid_map", "%d 0 1" % uid)
        write("/proc/self/gid_map", "%d 0 1" % gid)
        signal.signal(signal.SIGINT, signal.SIG_DFL)
        signal.signal(signal.SIGPIPE, signal.SIG_DFL)
        for name in [n for n in os.environ if n.lower().endswith("_proxy")]:
            del os.environ[name]
        status = 127
        os.execvp(command[0], command)
    except BaseException as e:
        print("loopback-only: cannot run %s: %s" % (command[0], e), file=sys.stderr, flush=True)
    finally:
        os._exit(status)


def dns_name(query: bytes) -> tuple[str, int]:
    """The name a DNS message asks for, and where its question section ends."""
    labels, i = [], 12
    while query[i]:
        labels.append(query[i + 1 : i + 1 + query[i]].decode("ascii", "replace"))
        i += 1 + query[i]
    return ".".join(labels), i + 5


def checksum(data: bytes) -> int:
    total = sum(struct.unpack("!%dH" % (len(data) // 2), data))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return ~total & 0xFFFF


def nxdomain(packet: bytes, header: int, end: int) -> bytes:
    """The IPv4 reply to a DNS query packet: no such name."""
    sport, dport = struct.unpack("!HH", packet[header : header + 4])
    query = packet[header + 8 :]
    answer = query[:2] + struct.pack("!5H", 0x8183, 1, 0, 0, 0) + query[12:end]
    # UDP checksum 0: not computed.
    udp = struct.pack("!4H", dport, sport, 8 + len(answer), 0) + answer
    ip = struct.pack("!BBHHHBBH", 0x45, 0, 20 + len(udp), 0, 0, 64, 17, 0) + packet[16:20] + packet[12:16]
    return ip[:10] + struct.pack("!H", checksum(ip)) + ip[12:] + udp


def inspect(packet: bytes) -> tuple[str | None, bytes, bytes | None]:
    """(what was tried, what tells one try from its retransmissions, reply).

    What was tried is None for a packet that does not count.
    """
    if packet[0] >> 4 == 4:
        header, protocol, address = (packet[0] & 15) * 4, packet[9], packet[16:20]
    else:
        header, protocol, address = 40, packet[6], packet[24:40]
    ip = ipaddress.ip_address(address)
    if ip.is_multicast or (ip.version == 6 and ip.is_link_local):
        return None, b"", None
    name = PROTOCOLS.get(protocol, "IP protocol %d" % protocol)
    if protocol not in (6, 17):
        return "%s to %s" % (name, ip), b"", None
    sport, dport = packet[header : header + 2], struct.unpack("!H", packet[header + 2 : header + 4])[0]
    if str(ip) == NAMESERVER and protocol == 17 and dport == 53:
        query = packet[header + 8 :]
        host, end = dns_name(query)
        what = None if host.lower().endswith(".invalid") else "DNS lookup of %s" % host
        return what, sport + query[:2], nxdomain(packet, header, end)
    return "%s to %s port %d" % (name, "[%s]" % ip if ip.version == 6 else ip, dport), sport, None


def record(tun: int, attempts: dict[str, set[bytes]]) -> None:
    """Read every packet waiting on the device."""
    while True:
        try:
            packet = os.read(tun, 65536)
        except BlockingIOError:
            return
        try:
            what, key, reply = inspect(packet)
        except (IndexError, struct.error):
            what, key, reply = "a malformed packet", b"", None
        if what:
            attempts.setdefault(what, set()).add(key)
        if reply:
            os.write(tun, reply)


def watch(tun: int, pid: int) -> tuple[int, dict[str, set[bytes]]]:
    attempts: dict[str, set[bytes]] = {}
    while True:
        select.select([tun], [], [], 0.1)
        done, status = os.waitpid(pid, os.WNOHANG)
        # After waitpid, so that what the command sent last is read too.
        record(tun, attempts)
        if done:
            return os.WEXITSTATUS(status) if os.WIFEXITED(status) else 128 + os.WTERMSIG(status), attempts


def main(command: list[str]) -> int:
    if not command or command[0].startswith("-"):
        print("usage: scripts/loopback-only.py <command> [<argument>...]", file=sys.stderr)
        return 125
    uid, gid = os.getuid(), os.getgid()
    try:
        if not sys.platform.startswith("linux"):
            raise OSError("this script needs Linux")
        tun = isolate(uid, gid)
    except OSError as e:
        print("loopback-only: %s\nloopback-only: command not run; see the requirements in %s" % (e, __file__), file=sys.stderr)
        return 125
    signal.signal(signal.SIGINT, signal.SIG_IGN)  # the command decides
    status, attempts = watch(tun, start(command, uid, gid))
    if not attempts:
        print("loopback-only: nothing but this machine was contacted", file=sys.stderr)
        return status
    prefix = "::error::" if "GITHUB_ACTIONS" in os.environ else "error: "
    print(prefix + "loopback-only: the command tried to reach another machine. Tests must use a server on 127.0.0.1; "
          "ones that need the live API are integration tests, which CI does not run.", file=sys.stderr)
    for what, tries in sorted(attempts.items()):
        print("  %s (%d)" % (what, len(tries)), file=sys.stderr)
    return status or 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
