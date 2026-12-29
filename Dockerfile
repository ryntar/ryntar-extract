FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p ryntar-extract-cli

FROM alpine:3
COPY --from=build /src/target/release/ryntar-extract /usr/local/bin/
USER nobody
EXPOSE 9998
ENTRYPOINT ["ryntar-extract"]
CMD ["serve", "--listen", "0.0.0.0:9998"]
