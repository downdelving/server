# The image of his world on Goldentooth (RFD 0040 C2): the server binary,
# static, for arm64 (the Pi 5s), his world's configuration and policy from
# this directory, and the world at one commit of `world`'s main. Nothing
# else: FROM scratch, so no shell, no package manager, no CA bundle (the
# server makes no network connection, RFD 0006 P3). A session in the
# container can run only `/downdelving` and its subcommands.
#
# Built from the root of a `server` checkout at a merged commit, on an
# arm64 machine (his Mac's podman VM is one), by
# controller/owner-bin/push-gt-image, which pushes it to
# registry.goldentooth.net (reachable only inside his network, so not from
# GitHub's runners):
#
#   podman build --platform linux/arm64 -f deploy/Dockerfile \
#       --build-arg WORLD_COMMIT=<40 hex> -t <tag> .
#
# The world is baked in, not synced: a new world commit is a new image and
# a restart, deployed by digest through gitops.

# rust:1-alpine (musl: a static binary by default), pinned by digest.
FROM docker.io/library/rust:1-alpine@sha256:b8769b1979dc43609b76fbdedeef1cf9eab05958d18dea18cf8a73e6f50a4ba8 AS build
RUN apk add --no-cache musl-dev git
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p downdelving \
 && strip target/release/downdelving \
 && ! ldd target/release/downdelving 2>/dev/null | grep -q '=>'
ARG WORLD_COMMIT
RUN test -n "$WORLD_COMMIT" \
 && git init -q /world \
 && git -C /world fetch -q --depth 1 https://github.com/downdelving/world "$WORLD_COMMIT" \
 && git -C /world -c advice.detachedHead=false checkout -q FETCH_HEAD \
 && test "$(git -C /world rev-parse HEAD)" = "$WORLD_COMMIT" \
 && rm -rf /world/.git /world/.github \
 && target/release/downdelving check /world
# Mount points, owned by the server's user, for the read-only root.
RUN mkdir -p /mnt/srv/world /mnt/second /mnt/tmp \
 && chown -R 10001:10001 /mnt/srv /mnt/second /mnt/tmp \
 && chmod 0700 /mnt/srv/world /mnt/second /mnt/tmp

FROM scratch
COPY --from=build /src/target/release/downdelving /downdelving
COPY deploy/goldentooth-world.toml deploy/goldentooth-world.policy /deploy/
COPY --from=build /world /world
COPY --from=build /mnt/ /
LABEL org.opencontainers.image.source="https://github.com/downdelving/server"
USER 10001:10001
# Exec form: the server is process 1 and gets SIGTERM itself (a clean stop).
ENTRYPOINT ["/downdelving", "serve", "--config", "/deploy/goldentooth-world.toml", "--world", "/world", "--data", "/srv/world/data"]
