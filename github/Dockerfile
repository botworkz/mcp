ARG BINARY_SOURCE=source


FROM rust:1.100.1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS toolchain


FROM toolchain AS builder
WORKDIR /workspace/github
COPY github /workspace/github
COPY VERSION /workspace
# For botwork-version, which reads it at compile time. Empty in a local build.
ARG BOTWORK_GIT_SHA=""
ENV BOTWORK_GIT_SHA=${BOTWORK_GIT_SHA}
RUN cargo build --release --locked


FROM scratch AS source
COPY --from=builder /workspace/github/target/release/botwork-mcp-github /botwork-mcp-github


FROM scratch AS prebuilt
COPY .ci-prebuilt/github/botwork-mcp-github /botwork-mcp-github


FROM ${BINARY_SOURCE} AS binary-source


FROM gcr.io/distroless/base-nossl-debian12:nonroot@sha256:be40c00dfabd86576d92666e87e406714d5618342de1a0c213ad232de255172e
ARG GIT_SHA=""
ARG BOTWORK_VERSION=""
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.source="https://github.com/botworkz/mcp"
LABEL org.opencontainers.image.version="${BOTWORK_VERSION}"
ENV RUST_BACKTRACE=1
# A published port reaches only this. In a pod of others', set it to 127.0.0.1:8000.
ENV GITHUB_MCP_LISTEN=0.0.0.0:8000
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/botwork-mcp-github"]
# From the toolchain and not the builder, so that a prebuilt binary builds nothing.
COPY --from=toolchain /lib/x86_64-linux-gnu/libgcc_s.so.1 \
    /lib/x86_64-linux-gnu/libgcc_s.so.1
COPY --from=binary-source /botwork-mcp-github /usr/local/bin/botwork-mcp-github
