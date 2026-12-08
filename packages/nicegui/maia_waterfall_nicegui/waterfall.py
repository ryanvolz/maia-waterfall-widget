import base64
import dataclasses
import logging
import os
import typing
from dataclasses import dataclass

import nicegui
import nicegui.events
import nicegui.props
import numpy as np
from nicegui import binding, dependencies, ui

logger = logging.getLogger("maia_waterfall_nicegui.waterfall")
logger.setLevel(os.environ.get("NICEGUI_MAIA_WATERFALL_LOG_LEVEL", "INFO"))
logger.propagate = False
_console_handler = logging.StreamHandler()
_console_handler.setLevel(logging.DEBUG)
logger.addHandler(_console_handler)


@dataclass
class PropsField:
    prop: str


@dataclass
class BindablePropsBase:
    """Base class for binding dataclass attributes into ui.element props.

    Inherit from this class in another dataclass to define the attributes/
    init arguments, and then inherit that argument dataclass along with
    *and before* ui.element to create a custom Element with bindable attributes
    attached to props.

    Prop names corresponding to attribute names are taken to be the attribute
    name with "_" replaced by "-" by default. To choose the prop name manually,
    annotate the dataclass field with a `PropsField` object where its `prop`
    attribute is set to the desired prop name:

    ```
    @dataclass(kw_only=True)
    class WaterfallArgs(BindablePropsBase):
        max_db: Annotated[float, PropsField(prop="waterfall-max-db")] = 3
    ```

    """

    # Dataclasses take over the __init__ arguments, so we need to pass through
    # the arguments that can be passed to a ui.element
    tag: dataclasses.InitVar[str | None] = None
    _client: dataclasses.InitVar[nicegui.client.Client | None] = dataclasses.field(
        default=None, kw_only=True
    )

    def __post_init__(self, tag, _client) -> None:
        super().__init__(tag, _client=_client)  # ty: ignore[unknown-argument, too-many-positional-arguments]
        # set event handlers and default values for descriptor attributes defined above
        # (initial values can be provided as __init__ arguments)
        for attr, attr_prop in self.iter_field_props():
            self.on(  # ty: ignore[missing-attribute]
                f"update:{attr_prop}",
                lambda e, attr=attr: self._handle_client_attr_change(attr, e.args),
                throttle=0.1,
            )
            self._props.set_optional(attr_prop, getattr(self, attr))  # ty: ignore[missing-attribute]

    def __init_subclass__(cls, **kwargs):
        super().__init_subclass__(**kwargs)

        # Define bindable properties for dataclass fields
        for attr, attr_prop in cls.iter_field_props():
            property = binding.BindableProperty(
                on_change=lambda sender, value, attr_prop=attr_prop: typing.cast(
                    typing.Self, sender
                )._handle_attr_change(attr_prop, value)
            )
            property.__set_name__(cls, name=attr)
            setattr(cls, attr, property)

    @classmethod
    def iter_field_props(cls):
        for field in dataclasses.fields(cls):
            attr = field.name
            attr_prop = attr.replace("_", "-")
            for annotation in getattr(field.type, "__metadata__", ()):
                if isinstance(annotation, PropsField):
                    attr_prop = annotation.prop
            yield attr, attr_prop

    def _handle_attr_change(self, attr_prop, value):
        logger.debug(f"Setting {attr_prop} to {value}")
        self._props[attr_prop] = value  # ty: ignore[missing-attribute]

    def _handle_client_attr_change(self, attr, value):
        logger.debug(f"Client changed {attr} to {value}")
        setattr(self, attr, value)

    def bind_attr(
        self,
        attr,
        target_object,
        target_name="value",
        forward=None,
        backward=None,
        strict=None,
    ):
        binding.bind(
            self,
            attr,
            target_object,
            target_name,
            forward=forward,
            backward=backward,
            self_strict=False,
            other_strict=strict,
        )
        return self

    def bind_attr_from(
        self, attr, target_object, target_name="value", backward=None, strict=None
    ):
        binding.bind_from(
            self,
            attr,
            target_object,
            target_name,
            backward=backward,
            self_strict=False,
            other_strict=strict,
        )
        return self

    def bind_attr_to(
        self, attr, target_object, target_name="value", forward=None, strict=None
    ):
        binding.bind_to(
            self,
            attr,
            target_object,
            target_name,
            forward=forward,
            self_strict=False,
            other_strict=strict,
        )
        return self

    def bind_all_to(self, target_object, forward=None, strict=None):
        for attr, _attr_prop in self.iter_field_props():
            self.bind_attr_to(attr, target_object, attr, forward=forward, strict=strict)
        return self


@dataclass(kw_only=True)
class WaterfallArgs(BindablePropsBase):
    """Waterfall arguments/attributes bound to corresponding props"""

    averaging_count: int = 1
    center_freq_hz: float = 0.0
    colormap: str = "turbo"
    max_db: float = 3.0
    min_db: float = -40
    num_freq_samples: int = 4096
    num_time_samples: int = 512
    sample_rate_hz: float = 10e6
    spectrum_rate_hz: float | None = None
    spectrum_visible: bool = False
    spectrum_url: str | None = None
    waterfall_visible: bool = True


class WaterfallBase(
    ui.element,
    default_classes="fit col",
    default_style="min-height: inherit; max-height: 0px",
):
    """Base class for shared Waterfall element functionality"""

    def __init_subclass__(cls, *, component_extras: list | None = None, **kwargs):
        super().__init_subclass__(**kwargs)

        # Add paths to be able to load extra files required by the main
        # component .js
        if cls.component is None:
            return
        if component_extras is None:
            component_extras = []
        hash = cls.component.key.split("/")[0]
        for component_extra in component_extras:
            key = f"{hash}/{component_extra}"
            if key not in dependencies.js_components:
                component = dependencies.JsComponent(
                    key=key,
                    name=f"{cls.component.name}_{component_extra}",
                    path=cls.component.path.parent / component_extra,
                )
                dependencies.js_components[component.key] = component

    def put_spectrum(
        self,
        linear_spectrum: np.ndarray[tuple[int, int], np.dtype[np.generic]],
    ):
        """Add a spectrum line or lines to the waterfall display.

        This sends the spectra to the client by calling a Javascript method
        through the NiceGUI connection. To send spectra some other way, such as
        through a WebSocket, set the `spectrum_url` attribute to the address that
        the client should listen at.

        Parameters
        ----------
        linear_spectrum : np.ndarray[tuple[int | int, int], np.dtype[np.generic]]
            One-dimensional array containing a line of spectral power to add to the
            waterfall display, or a two-dimensional array of multiple such spectra.
            The array must give the linear power and will subsequently be converted
            to decibels for display. Note that all values will be converted to
            32-bit floating point.

        """
        spec_f32 = np.ascontiguousarray(linear_spectrum, dtype="<f4")
        if len(spec_f32.shape) == 1:
            spectra = [spec_f32]
        else:
            spectra = [s for s in spec_f32]
        for spec in spectra:
            payload = {
                "data": base64.b64encode(spec.tobytes(order="C")).decode(),
                "dtype": "<float32",
                "shape": spec.shape,
            }
            self.run_method("put_spectrum", payload)


class Waterfall(
    WaterfallArgs,
    WaterfallBase,
    component="components/waterfall.js",
    component_extras=["_Waterfall.js"],
):
    """Waterfall element without built-in toolbar or controls"""


@dataclass(kw_only=True)
class WaterfallWithToolbarArgs(
    WaterfallArgs,
):
    """WaterfallWithToolbar arguments/attributes bound to corresponding props"""

    range_max_db: float = 10
    range_min_db: float = -150
    toolbar_height: float = 40
    toolbar_max_height: float = 40


class WaterfallWithToolbar(
    WaterfallWithToolbarArgs,
    WaterfallBase,
    component="components/waterfall_with_toolbar.js",
    component_extras=["_Waterfall.js"],
):
    """Waterfall element with built-in toolbar providing display controls"""
