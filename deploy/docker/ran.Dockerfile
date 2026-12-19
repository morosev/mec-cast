# syntax=docker/dockerfile:1
# The RAN side's Rust binaries on a slim runtime: ran-collector (the DU's and
# the CU's metrics, the entrypoint) and pkt-tap (one row per packet at a
# vantage point; compose sets `entrypoint: pkt-tap`).
#
# Build from the repo root:
#   docker build -f deploy/docker/ran.Dockerfile -t mec-cast-ran .
#
# VCS_REF/VERSION are stamped as OCI labels so a running container can be
# traced back to a commit without a checkout beside it. scripts/version.sh
# compares the label against the local HEAD and warns when a host is running
# an image built from different source — the failure that silently detaches
# a measurement campaign from the code that produced it.
#   --build-arg VCS_REF=$(git rev-parse HEAD)

FROM rust:1-bookworm AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY telemetry ./telemetry
COPY ran ./ran
# linux-ptp: open the host PHC passed in as PTP_DEVICE, so every KPI entry
# carries a real ptp.reliable. Without it the device is ignored, which is how
# the collector shipped for its whole life.
RUN cargo build --release -p ran-collector -p pkt-tap -p trace-join \
        --features ran-collector/linux-ptp,pkt-tap/linux-ptp

FROM debian:bookworm-slim

ARG VCS_REF=unknown
ARG VERSION=unknown
LABEL org.opencontainers.image.title="mec-cast-ran" \
      org.opencontainers.image.description="OCUDU DU/CU metrics collector, packet tap and trace-join" \
      org.opencontainers.image.source="https://github.com/morosev/mec-cast" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.revision="${VCS_REF}" \
      org.opencontainers.image.version="${VERSION}"

# ARG is build-time only. ran/collector/src/admin.rs reads $VCS_REF at runtime
# to report its commit to the admin control plane; without this the value is
# empty and the version-skew check cannot fire. Same reason as ros.Dockerfile.
ENV VCS_REF=${VCS_REF} \
    VERSION=${VERSION}

RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /build/target/release/ran-collector /usr/local/bin/ran-collector
COPY --from=build /build/target/release/pkt-tap /usr/local/bin/pkt-tap
COPY --from=build /build/target/release/trace-join /usr/local/bin/trace-join
WORKDIR /
ENTRYPOINT ["/usr/local/bin/ran-collector"]
