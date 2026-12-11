ARG DEBIAN_RELEASE=trixie

FROM rust:1.100.1-$DEBIAN_RELEASE AS builder

WORKDIR /app

COPY ./src ./src
COPY Cargo.* ./

RUN cargo build --release

# Distroless has no shell, so prepare the DB directory here and copy it over.
RUN mkdir -p /out/db

# Distroless (glibc + libgcc + ca-certificates, no shell/apt/perl) keeps the
# runtime free of unused Debian packages. The debian13 suffix must match
# DEBIAN_RELEASE (trixie) so glibc matches the builder. There is no package
# manager: refresh security fixes by rebuilding with `--pull`.
FROM gcr.io/distroless/cc-debian13 AS runtime

COPY --from=builder /app/target/release/atlas /usr/local/bin/atlas
COPY --from=builder --chown=65534:65534 /out/db /opt/atlas/db

USER 65534:65534

ENV DB_PATH=/opt/atlas/db

# CMD rather than ENTRYPOINT, so `docker run <image> atlas init` and Kubernetes `args: ["atlas", ...]`
# keep working as they did with the Debian based image.
CMD ["atlas"]
