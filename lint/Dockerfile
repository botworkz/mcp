ARG BINARY_SOURCE=source


FROM rust:1.100.1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS builder
WORKDIR /workspace/lint
COPY lint /workspace/lint
COPY VERSION /workspace
# For botwork-version, which reads it at compile time. Empty in a local build.
ARG BOTWORK_GIT_SHA=""
ENV BOTWORK_GIT_SHA=${BOTWORK_GIT_SHA}
RUN cargo build --release --locked


FROM scratch AS source
COPY --from=builder /workspace/lint/target/release/botwork-mcp-lint /botwork-mcp-lint


FROM scratch AS prebuilt
COPY .ci-prebuilt/lint/botwork-mcp-lint /botwork-mcp-lint


FROM ${BINARY_SOURCE} AS binary-source


# Not distroless, as the server starts git, tar and timeout.
FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
ARG GIT_SHA=""
ARG BOTWORK_VERSION=""
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.source="https://github.com/botworkz/mcp"
LABEL org.opencontainers.image.version="${BOTWORK_VERSION}"
# Debian's packages are those of the image's own date, which its sources name in a comment: so the
# digest above pins them too.
RUN sed -i -E '/^# http:\/\/snapshot\.debian\.org\//{N;s/^# (.*)\nURIs: .*$/URIs: \1\nCheck-Valid-Until: no/}' \
        /etc/apt/sources.list.d/debian.sources \
    && test "$(grep -c '^URIs: ' /etc/apt/sources.list.d/debian.sources)" \
        = "$(grep -c '^URIs: http://snapshot\.debian\.org/' /etc/apt/sources.list.d/debian.sources)" \
    && apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git xz-utils \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -o 65532 -g 65532 /data
COPY lint/config.yaml /etc/mcp-lint/config.yaml
COPY --from=binary-source /botwork-mcp-lint /usr/local/bin/botwork-mcp-lint
ENV RUST_BACKTRACE=1
ENV LINT_CONFIG=/etc/mcp-lint/config.yaml
ENV LINT_DATA=/data
# A published port reaches only this. In a pod of others', set it to 127.0.0.1:8000.
ENV LINT_MCP_LISTEN=0.0.0.0:8000
EXPOSE 8000
VOLUME /data
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/botwork-mcp-lint"]
