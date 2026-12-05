---
name: Bug report
about: Report a reproducible Aegis kernel, userspace, or QEMU regression
title: ""
labels: []
assignees: []
---

## Behavior

Describe what happened and what you expected.

## Environment

- Aegis version, tag, or commit
- Host OS version and architecture
- Output of `qemu-system-aarch64 --version` and `rustc --version`
- Build profile and whether `disk.img` was freshly generated or reused

## Reproduction

Paste the build and boot commands, any custom QEMU flags, and the commands entered at `aegis>` or `sh>`.

## Serial output

Paste the relevant serial output from boot through the failure, including any panic or exception lines. If `./scripts/test-qemu.sh` failed, include its first `FAIL` line.
