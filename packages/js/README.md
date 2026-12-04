# maia-waterfall and maia-waterfall-web

## Development

We recommend using [pixi](https://pixi.prefix.dev) for development.
It will automatically manage virtual environments and dependencies for you.

There are two environments related to the js package. The `js` environment contains the built (Conda) package and its dependencies, while the `js-dev` environment contains the development dependencies as defined in the build and host environments of the package recipe. The latter should be used for the development tools, while the former should be used to access the built Javascript libraries.

To update dependencies and lockfiles:
```sh
pixi update -e js -e js-dev
pixi run cargo-update
```

To publish the `maia-waterfall` Javascript package to npm:
```sh
pixi run npm-publish
```

## License

Licensed under either of

 * Apache License, Version 2.0
   ([LICENSE-APACHE](LICENSE-APACHE) or http://www.apache.org/licenses/LICENSE-2.0)
 * MIT license
   ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.

## Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
