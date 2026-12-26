# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

ARG BASE
FROM ${BASE}
RUN pacman -Syu --noconfirm --needed systemd curl procps-ng iproute2 python
CMD ["/sbin/init"]
