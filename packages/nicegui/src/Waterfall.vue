<script setup>
import { onMounted, onUnmounted, ref, useId, watchEffect } from "vue";
import { vResizeObserver } from "@vueuse/components";
import { make_waterfall } from "maia-waterfall";

const props = defineProps({
    // Normal props that are only set by the parent
    numFreqSamples: { type: Number, required: true },
    numTimeSamples: { type: Number, required: true },

    // Props for "model" values (there is an accompanying emit when changed)
    // We use these and define the emits manually instead of using defineModel()
    // because most of these are already defined as local state in the
    // `waterfall` object and this way we don't have to have duplicate local
    // state variables to manage and keep in sync.
    averagingCount: Number,
    centerFreqHz: Number,
    colormap: String,
    maxDb: Number,
    minDb: Number,
    sampleRateHz: Number,
    spectrumRateHz: [Number, null],
    spectrumVisible: Boolean,
    waterfallVisible: Boolean,
});

const waterfallCanvasId = useId();
const waterfall = ref({});

// For updating values that are stored locally and can be changed
// locally in the client from the corresponding props
const update_from_props = () => {
    if (typeof waterfall.value.set_freq_samprate === "function") {
        waterfall.value.averaging_count = props.averagingCount ?? 1;
        waterfall.value.colormap = props.colormap ?? "turbo";
        waterfall.value.spectrum_visible = props.spectrumVisible;
        waterfall.value.waterfall_max_db = props.maxDb ?? 3;
        waterfall.value.waterfall_min_db = props.minDb ?? -40;
        waterfall.value.waterfall_update_rate_hz = props.spectrumRateHz ?? null;
        waterfall.value.waterfall_visible = props.waterfallVisible;
        waterfall.value.set_freq_samprate(props.centerFreqHz ?? 0, props.sampleRateHz ?? 10e6);
    }
}
// Set initial local values from props and react to updates
watchEffect(update_from_props);

// The waterfall object emits all of these on the canvas when values change
const emit = defineEmits([
    "update:averaging-count",
    "update:center-freq-hz",
    "update:colormap",
    "update:max-db",
    "update:min-db",
    "update:sample-rate-hz",
    "update:spectrum-rate-hz",
    "update:spectrum-visible",
    "update:waterfall-visible"
]);

onMounted(() => {
    waterfall.value = make_waterfall(
        waterfallCanvasId,
        props.numFreqSamples,
        props.numTimeSamples,
    );
    update_from_props();
});

onUnmounted(() => {
    console.log("Unmounted")
})

const put_spectrum = (args) => {
    const bytes = Uint8Array.fromBase64(args.data);
    const spec = new Float32Array(bytes.buffer);
    waterfall.value.put_waterfall_spectrum?.(spec);
}

function handle_canvas_resize() {
    waterfall.value.resize_canvas?.();
}

defineExpose({ put_spectrum, waterfall });
</script>

<template>
    <div class="column no-wrap">
        <canvas class="fit col" :id="waterfallCanvasId" v-resize-observer:1000="handle_canvas_resize"
            @AveragingCount="$emit('update:averaging-count', $event.detail); console.log(`ac ${$event.detail}`)"
            @CenterFreqHz="$emit('update:center-freq-hz', $event.detail); console.log(`cf ${$event.detail}`)"
            @Colormap="$emit('update:colormap', $event.detail); console.log(`cm ${$event.detail}`)"
            @MaxDb="$emit('update:max-db', $event.detail); console.log(`mx ${$event.detail}`)"
            @MinDb="$emit('update:min-db', $event.detail); console.log(`mn ${$event.detail}`)"
            @SampleRateHz="$emit('update:sample-rate-hz', $event.detail); console.log(`sr ${$event.detail}`)"
            @SpectrumVisible="$emit('update:spectrum-visible', $event.detail); console.log(`sv ${$event.detail}`)"
            @UpdateRateHz="$emit('update:spectrum-rate-hz', $event.detail); console.log(`ur ${$event.detail}`)"
            @WaterfallVisible="$emit('update:waterfall-visible', $event.detail); console.log(`wv ${$event.detail}`)"
            :style="'user-select: none; -webkit-user-select: none; -ms-user-select: none'" />
    </div>
</template>
