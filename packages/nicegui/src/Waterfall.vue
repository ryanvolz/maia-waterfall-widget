<script setup>
import { useQuasar } from "quasar";
import { onMounted, onUnmounted, ref, useId, watch, watchEffect } from "vue";
import { vResizeObserver } from "@vueuse/components";
import { make_waterfall } from "maia-waterfall";

const $q = useQuasar();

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
    spectrumUrl: [String, null],
    waterfallVisible: Boolean,
});

// We emit these in response to native events captured from the waterfall canvas
const emit = defineEmits([
    "update:averaging-count",
    "update:center-freq-hz",
    "update:colormap",
    "update:max-db",
    "update:min-db",
    "update:num-freq-samples",
    "update:num-time-samples",
    "update:sample-rate-hz",
    "update:spectrum-connected",
    "update:spectrum-rate-hz",
    "update:spectrum-visible",
    "update:spectrum-url",
    "update:waterfall-visible"
]);

// Store waterfall settings in browser session storage, with initial values from props if not found in storage
const averagingCount = $q.sessionStorage.useStorage("averagingCount", { default: () => props.averagingCount ?? 1 });
const centerFreqHz = $q.sessionStorage.useStorage("centerFreqHz", { default: () => props.centerFreqHz ?? 0 });
const colormap = $q.sessionStorage.useStorage("colormap", { default: () => props.colormap ?? "turbo" });
const maxDb = $q.sessionStorage.useStorage("maxDb", { default: () => props.maxDb ?? 3 });
const minDb = $q.sessionStorage.useStorage("minDb", { default: () => props.minDb ?? -40 });
const numFreqSamples = $q.sessionStorage.useStorage("numFreqSamples", { default: () => props.numFreqSamples });
const numTimeSamples = $q.sessionStorage.useStorage("numTimeSamples", { default: () => props.numTimeSamples });
const sampleRateHz = $q.sessionStorage.useStorage("sampleRateHz", { default: () => props.sampleRateHz ?? 10e6 });
const spectrumRateHz = $q.sessionStorage.useStorage("spectrumRateHz", { default: () => props.spectrumRateHz ?? null });
const spectrumVisible = $q.sessionStorage.useStorage("spectrumVisible", { default: () => props.spectrumVisible });
const spectrumUrl = $q.sessionStorage.useStorage("spectrumUrl", { default: () => props.spectrumUrl });
const waterfallVisible = $q.sessionStorage.useStorage("waterfallVisible", { default: () => props.waterfallVisible });

// Update the stored settings when props change
watch(() => props.averagingCount, (newVal) => averagingCount.value = newVal);
watch(() => props.centerFreqHz, (newVal) => centerFreqHz.value = newVal);
watch(() => props.colormap, (newVal) => colormap.value = newVal);
watch(() => props.maxDb, (newVal) => maxDb.value = newVal);
watch(() => props.minDb, (newVal) => minDb.value = newVal);
watch(() => props.numFreqSamples, (newVal) => numFreqSamples.value = newVal);
watch(() => props.numTimeSamples, (newVal) => numTimeSamples.value = newVal);
watch(() => props.sampleRateHz, (newVal) => sampleRateHz.value = newVal);
watch(() => props.spectrumRateHz, (newVal) => spectrumRateHz.value = newVal);
watch(() => props.spectrumVisible, (newVal) => spectrumVisible.value = newVal);
watch(() => props.spectrumUrl, (newVal) => spectrumUrl.value = newVal);
watch(() => props.waterfallVisible, (newVal) => waterfallVisible.value = newVal);

// Emit the initial values so parents know if it is different than the initial prop
if (averagingCount.value !== props.averagingCount) {
    emit("update:averaging-count", averagingCount.value);
}
if (centerFreqHz.value !== props.centerFreqHz) {
    emit("update:center-freq-hz", centerFreqHz.value);
}
if (colormap.value !== props.colormap) {
    emit("update:colormap", colormap.value);
}
if (maxDb.value !== props.maxDb) {
    emit("update:max-db", maxDb.value);
}
if (minDb.value !== props.minDb) {
    emit("update:min-db", minDb.value);
}
if (numFreqSamples.value !== props.numFreqSamples) {
    emit("update:num-freq-samples", numFreqSamples.value);
}
if (numTimeSamples.value !== props.numTimeSamples) {
    emit("update:num-time-samples", numTimeSamples.value);
}
if (sampleRateHz.value !== props.sampleRateHz) {
    emit("update:sample-rate-hz", sampleRateHz.value);
}
if (spectrumRateHz.value !== props.spectrumRateHz) {
    emit("update:spectrum-rate-hz", spectrumRateHz.value);
}
if (spectrumVisible.value !== props.spectrumVisible) {
    emit("update:spectrum-visible", spectrumVisible.value);
}
if (spectrumUrl.value !== props.spectrumUrl) {
    emit("update:spectrum-url", spectrumUrl.value);
}
if (waterfallVisible.value !== props.waterfallVisible) {
    emit("update:waterfall-visible", waterfallVisible.value);
}

// A new instance starts disconnected. Emitting this also clears a stale value
// after the waterfall is remounted.
emit("update:spectrum-connected", false);

const waterfallCanvasId = useId();
const waterfall = ref(null);

// Runtime state from the waterfall. Not stored in session storage.
const spectrumConnected = ref(false);
// Cleared on unmount, so that events from a removed instance are ignored
let mounted = true;

// For updating waterfall when the local settings refs change
const update_from_local_refs = () => {
    if (waterfall.value !== null) {
        waterfall.value.averaging_count = averagingCount.value;
        waterfall.value.colormap = colormap.value;
        waterfall.value.spectrum_visible = spectrumVisible.value;
        waterfall.value.spectrum_url = spectrumUrl.value;
        waterfall.value.waterfall_max_db = maxDb.value;
        waterfall.value.waterfall_min_db = minDb.value;
        waterfall.value.waterfall_update_rate_hz = spectrumRateHz.value;
        waterfall.value.waterfall_visible = waterfallVisible.value;
        waterfall.value.set_freq_samprate(centerFreqHz.value, sampleRateHz.value);
    }
}
// Set initial waterfall properties from local refs and react to updates
watchEffect(update_from_local_refs);

onMounted(() => {
    waterfall.value = make_waterfall(
        waterfallCanvasId,
        numFreqSamples.value,
        numTimeSamples.value,
    );
    update_from_local_refs();
});

onUnmounted(() => {
    mounted = false;
    waterfall.value?.stop_spectrum?.();
    waterfall.value = null;
});

function put_spectrum(args) {
    const bytes = Uint8Array.fromBase64(args.data);
    const spec = new Float32Array(bytes.buffer);
    waterfall.value.put_waterfall_spectrum?.(spec);
}

function handle_canvas_resize() {
    waterfall.value.resize_canvas?.();
}

// Called by the waterfall when the spectrum listener connects or disconnects
function handle_connected(event) {
    if (!mounted) return;
    spectrumConnected.value = event.detail;
    emit("update:spectrum-connected", event.detail);
}

// The waterfall reports things the user should know, such as a rate that does not
// match the spectra, as Notification events with a detail of { kind, message }.
// The kind is "info", "warning" or "error".
function handle_notification(event) {
    if (!mounted) return;
    const { kind, message } = event.detail;
    const type = ["info", "warning", "error"].includes(kind) ? kind : "info";
    $q.notify({
        type,
        message,
        // A notice with the same message replaces the one that is showing, instead of
        // stacking up while the condition lasts
        group: `waterfall-${type}-${message}`,
        multiLine: true,
        timeout: type === "error" ? 0 : 8000,
        actions: [{ icon: "close", color: "white", round: true, dense: true, "aria-label": "Dismiss" }],
    });
}

defineExpose({ put_spectrum, spectrumConnected, waterfall });
</script>

<template>
    <div class="column no-wrap">
        <canvas class="fit col" :id="waterfallCanvasId" v-resize-observer:1000="handle_canvas_resize"
            @AveragingCount="$emit('update:averaging-count', $event.detail)"
            @CenterFreqHz="$emit('update:center-freq-hz', $event.detail)"
            @Colormap="$emit('update:colormap', $event.detail)" @MaxDb="$emit('update:max-db', $event.detail)"
            @MinDb="$emit('update:min-db', $event.detail)"
            @Notification="handle_notification"
            @SampleRateHz="$emit('update:sample-rate-hz', $event.detail)" @SpectrumConnected="handle_connected"
            @SpectrumVisible="$emit('update:spectrum-visible', $event.detail)"
            @SpectrumUrl="$emit('update:spectrum-url', $event.detail ?? '')"
            @UpdateRateHz="$emit('update:spectrum-rate-hz', $event.detail)"
            @WaterfallVisible="$emit('update:waterfall-visible', $event.detail)"
            :style="'user-select: none; -webkit-user-select: none; -ms-user-select: none;'" />
    </div>
</template>
