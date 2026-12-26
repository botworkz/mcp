ARG BINARY_SOURCE=source


FROM rust:1.100.1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS toolchain


FROM toolchain AS builder
WORKDIR /workspace/matrix-bridge
COPY matrix-bridge /workspace/matrix-bridge
COPY VERSION /workspace
# For botwork-version, which reads it at compile time. Empty in a local build.
ARG BOTWORK_GIT_SHA=""
ENV BOTWORK_GIT_SHA=${BOTWORK_GIT_SHA}
RUN cargo build --release --locked


FROM scratch AS source
COPY --from=builder /workspace/matrix-bridge/target/release/matrix-bridge /matrix-bridge


FROM scratch AS prebuilt
COPY .ci-prebuilt/matrix-bridge/matrix-bridge /matrix-bridge


FROM ${BINARY_SOURCE} AS binary-source


# Debian 13, as a binary built on CI's runner needs glibc 2.38.
FROM gcr.io/distroless/base-nossl-debian13:nonroot@sha256:202758b50b32f2505ae15f2cb35558d04bbeb95a33f92e9bb6124079978a7612
ARG GIT_SHA=""
ARG BOTWORK_VERSION=""
LABEL org.opencontainers.image.revision="${GIT_SHA}"
LABEL org.opencontainers.image.source="https://github.com/botworkz/mcp"
LABEL org.opencontainers.image.version="${BOTWORK_VERSION}"
ENV RUST_BACKTRACE=1
# It listens on 127.0.0.1:8000, for a session in the same pod: whoever can reach it can
# post as the account. $MATRIX_BRIDGE_LISTEN is another address.
ENTRYPOINT ["/usr/local/bin/matrix-bridge"]
CMD ["http"]
# From the toolchain and not the builder, so that a prebuilt binary builds nothing.
COPY --from=toolchain /lib/x86_64-linux-gnu/libgcc_s.so.1 \
    /lib/x86_64-linux-gnu/libgcc_s.so.1
COPY --from=binary-source /matrix-bridge /usr/local/bin/matrix-bridge
