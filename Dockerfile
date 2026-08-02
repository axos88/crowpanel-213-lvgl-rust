# Reproducible build of the CrowPanel ESP32-S3 2.13" e-paper firmware.
#
# The espressif/idf-rust image ships the `esp` Rust toolchain (Xtensa LX7
# codegen) and the ESP-IDF build prerequisites; `esp-idf-sys` fetches and builds
# its own ESP-IDF via embuild during `cargo build` (the first build is slow — it
# compiles all of ESP-IDF — then it's cached).
FROM espressif/idf-rust:esp32s3_latest

WORKDIR /project

# Source only (see .dockerignore — target/ and .git/ are excluded).
COPY --chown=esp:esp . .

# Use the developer's src/secrets.rs if it was in the build context; otherwise
# (e.g. CI, where it's gitignored) fall back to the example placeholders so the
# build still compiles.
RUN [ -f src/secrets.rs ] || cp src/secrets.rs.example src/secrets.rs

# Build the release firmware. The esp env (LIBCLANG_PATH, PATH, toolchain) comes
# from the image's export script.
RUN . "${HOME}/export-esp.sh" && cargo build --release

CMD ["bash"]
