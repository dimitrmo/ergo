# The binary and UI are built outside (make addon), so the image build on the
# Pi only copies files and takes seconds.
# The official nginx image (mainline) on Alpine; rootfs replaces its
# conf.d/default.conf with ergo's server.
FROM nginx:1.31-alpine

ARG BUILD_ARCH=amd64

# ergo runs as its own user; run.sh keeps root only for start-up chores and
# nginx's master process (its workers are the nginx user).
RUN apk add --no-cache su-exec \
    && addgroup -S -g 1000 ergo \
    && adduser -S -D -H -u 1000 -G ergo -h /data -s /sbin/nologin ergo

COPY rootfs /
COPY ui /usr/share/ergo/ui
COPY ergo-icons.js /usr/share/ergo/ergo-icons.js
COPY bin/ergo-${BUILD_ARCH} /usr/bin/ergo

ENV ERGO_DATA_DIR=/data
# The API listens on a Unix socket that only nginx uses, never on a TCP port
# that workflow HTTP steps could reach.
ENV ERGO_SOCKET=/run/ergo/api.sock

# Liveness goes through nginx to the backend, so a dead nginx or a dead
# backend both mark the container unhealthy and get the add-on restarted.
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD wget -qO- http://127.0.0.1:8099/health || exit 1

# The base image stops nginx with SIGQUIT and starts through its own
# entrypoint; ergo is the main process here and shuts down cleanly on SIGTERM.
STOPSIGNAL SIGTERM
ENTRYPOINT []
CMD ["/usr/bin/run.sh"]
