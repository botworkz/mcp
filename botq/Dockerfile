ARG BINARY_SOURCE=source


FROM rust:1.100.1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS toolchain


FROM toolchain AS builder
WORKDIR /workspace/botq
COPY botq /workspace/botq
COPY VERSION /workspace
# For botwork-version, which reads it at compile time. Empty in a local build.
ARG BOTWORK_GIT_SHA=""
ENV BOTWORK_GIT_SHA=${BOTWORK_GIT_SHA}
RUN cargo build --release --locked


FROM scratch AS source
COPY --from=builder /workspace/botq/target/release/botwork-mcp-botq /botwork-mcp-botq


FROM scratch AS prebuilt
COPY .ci-prebuilt/botq/botwork-mcp-botq /botwork-mcp-botq


FROM ${BINARY_SOURCE} AS binary-source


# Debian 13, as a binary built on CI's runner needs glibc 2.38.
FROM gcr.io/distroless/base-nossl-debian13:nonroot@sha256:a6d287ece9070d33e24682f426e24c95f3ee30ca5a5ffc0826d6be87aba0441b
ARG GIT_SHA=""
ARG BOTWORK_VERSION=""
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.source="https://github.com/botworkz/mcp"
LABEL org.opencontainers.image.version="${BOTWORK_VERSION}"
ENV RUST_BACKTRACE=1
# Listens on 127.0.0.1:8000 by default, as the server has no authentication. To use a
# published port, set BOTQ_MCP_LISTEN=0.0.0.0:8000.
ENTRYPOINT ["/usr/local/bin/botwork-mcp-botq"]
# From the toolchain and not the builder, so that a prebuilt binary builds nothing.
COPY --from=toolchain /lib/x86_64-linux-gnu/libgcc_s.so.1 \
    /lib/x86_64-linux-gnu/libgcc_s.so.1
COPY --from=binary-source /botwork-mcp-botq /usr/local/bin/botwork-mcp-botq
