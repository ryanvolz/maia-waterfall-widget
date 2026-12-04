# maia_waterfall_widget

## Installation

```sh
pip install maia_waterfall_widget
```

or with [uv](https://github.com/astral-sh/uv):

```sh
uv add maia_waterfall_widget
```

## Development

We recommend using [pixi](https://pixi.prefix.dev) for development.
It will automatically manage virtual environments and dependencies for you.

There are two environments related to the widget package. The `widget` environment contains the built (Conda) package and its dependencies, while the `widget-dev` environment contains the development dependencies and an editable installation of the `maia_waterfall_widget` package. The latter should be used for development, while the former can be used for testing a clean installation.

To run the example Jupyter notebook demonstrating the widget in development mode:
```sh
pixi run widget-dev
```

This will auto-reload when any changes are made to the Python source or Javascript wrapper. If changes are also made in the `packages/js` package to the Rust WebAssembly library, those will not be detected automatically while a `widget-dev` task is running. You will need to trigger a library rebuild by running:
```sh
pixi run build-widget-js
```

If you update the `package.json` file to add/remove dependencies for the Vue components, update the lock file with:
```sh
pixi run lock-update-widget
```

If you update the `pyproject.toml` or `recipe.yaml` to add/remove dependencies, update the pixi lock file with:
```sh
pixi update -e widget -e widget-dev
```

To build `maia_waterfall_widget` Python wheel and sdist that will be placed in the `dist/` directory:
```sh
pixi run build-widget-wheel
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
