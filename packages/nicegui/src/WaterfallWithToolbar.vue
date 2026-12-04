<script setup>
import { computed, ref, useTemplateRef, watch } from "vue";

import Waterfall from "./Waterfall.vue";

const averagingCount = defineModel("averagingCount", { type: Number });
const centerFreqHz = defineModel("centerFreqHz", { type: Number });
const colormap = defineModel("colormap", { type: String });
const maxDb = defineModel("maxDb", { type: Number });
const minDb = defineModel("minDb", { type: Number });
const numFreqSamples = defineModel("numFreqSamples", { type: Number, required: true });
const numTimeSamples = defineModel("numTimeSamples", { type: Number, required: true });
const rangeMaxDb = defineModel("rangeMaxDb", { type: Number, default: 10 });
const rangeMinDb = defineModel("rangeMinDb", { type: Number, default: -150 });
const sampleRateHz = defineModel("sampleRateHz", { type: Number });
const spectrumRateHz = defineModel("spectrumRateHz", { type: [Number, null] });
const spectrumVisible = defineModel("spectrumVisible", { type: Boolean });
const toolbarHeight = defineModel("toolbarHeight", { type: Number, default: 40 });
const toolbarMaxHeight = defineModel("toolbarMaxHeight", { type: Number, default: 40 });
const waterfallVisible = defineModel("waterfallVisible", { type: Boolean });

// const props = defineProps({
//     // Normal props that are only set by the parent
//     rangeMaxDb: { type: Number, default: 10 },
//     rangeMinDb: { type: Number, default: -150 },
//     toolbarMaxHeight: { type: Number, default: 40 },

//     // Props for "model" values (there is an accompanying emit when changed)
//     // We use these and define the emits manually instead of using defineModel()
//     // because most of these are already defined as local state in the
//     // `waterfall` object and this way we don't have to have duplicate local
//     // state variables to manage and keep in sync.
//     toolbarHeight: { type: Number, default: 40 },

//     // Props belonging to the underlying Waterfall component
//     averagingCount: Number,
//     colormap: String,
//     maxDb: Number,
//     minDb: Number,
//     numFreqSamples: { type: Number, required: true },
//     numTimeSamples: { type: Number, required: true },
//     spectrumVisible: Boolean,
//     waterfallVisible: Boolean,
// });

// const emit = defineEmits([
//     "update:averaging-count",
//     "update:colormap",
//     "update:max-db",
//     "update:min-db",
//     "update:num-freq-samples",
//     "update:num-time-samples",
//     "update:spectrum-visible",
//     "update:toolbar-height",
//     "update:waterfall-visible"
// ]);

const averagingCountNonlinear = computed({
    get() {
        return Math.pow(averagingCount.value, 1 / 3)
    },
    set(newVal) {
        averagingCount.value = Math.round(Math.pow(newVal, 3));
    }
})

const colormapOptions = [
    { label: "Turbo", value: "turbo" },
    { label: "Viridis", value: "viridis" },
    { label: "Inferno", value: "inferno" },
]

const updateRangeDb = (event) => {
    if (maxDb.value !== event.max) {
        maxDb.value = event.max;
    }
    if (minDb.value !== event.min) {
        minDb.value = event.min;
    }
}

const waterfallRefreshCounter = ref(0);
const forceRerender = () => {
    waterfallRefreshCounter.value += 1;
}
watch(numFreqSamples, forceRerender);
watch(numTimeSamples, forceRerender);

watch(centerFreqHz, (newVal) => { console.log(newVal) });

const waterfallRef = useTemplateRef("waterfall");

const put_spectrum = (args) => {
    return waterfallRef.value.put_spectrum(args);
}

defineExpose({ put_spectrum });
</script>

<template>
    <q-splitter :model-value="toolbarHeight" horizontal reverse unit="px" :limits="[0, toolbarMaxHeight]"
        before-class="column no-wrap">
        <template #before>
            <Waterfall ref="waterfall" :key="waterfallRefreshCounter" class="fit col"
                v-model:center-freq-hz="centerFreqHz" v-model:sample-rate-hz="sampleRateHz"
                v-model:spectrum-rate-hz="spectrumRateHz" :averaging-count="averagingCount" :colormap="colormap"
                :max-db="maxDb" :min-db="minDb" :spectrum-visible="spectrumVisible"
                :waterfall-visible="waterfallVisible"
                :num-freq-samples="numFreqSamples" :num-time-samples="numTimeSamples" />
        </template>

        <template #after>
            <div class="fit row q-gutter-x-xs justify-center items-start">
                <slot name="before"></slot>
                <q-checkbox class="col-auto q-pr-xs" v-model="waterfallVisible" label="Waterfall">
                    <q-tooltip cursor-position delay="1000" anchor="center" self="bottom">Toggle waterfall
                        visibility</q-tooltip>
                </q-checkbox>
                <q-checkbox class="col-auto q-pr-xs" v-model="spectrumVisible" label="Spectrum">
                    <q-tooltip cursor-position delay="1000" anchor="center" self="bottom">Toggle spectrum
                        visibility</q-tooltip>
                </q-checkbox>
                <q-select class="col-auto q-ml-sm" style="min-width: 7em" v-model="colormap" :options="colormapOptions"
                    label="Colormap" emit-value map-options stack-label dense options-dense borderless />
                <q-field class="col q-mx-xs" style="min-width: 18em; max-width: 40em" label="Colormap limits [dB]"
                    stack-label borderless dense>
                    <template #before>
                        <q-input class="col-auto q-ml-sm" v-model.number.lazy="minDb" type="number" label="Min"
                            :min="rangeMinDb" :max="maxDb" stack-label dense borderless />
                    </template>
                    <template #control>
                        <q-range class="q-mt-sm" :model-value="{ min: minDb, max: maxDb }"
                            @update:model-value="updateRangeDb" :min="rangeMinDb" :max="rangeMaxDb" :step="1" snap
                            :markers="10" drag-range dense />
                    </template>
                    <template #after>
                        <q-input class="col-auto q-mr-sm" v-model.number.lazy="maxDb" type="number" label="Max"
                            :min="minDb" :max="rangeMaxDb" stack-label dense borderless />
                    </template>
                </q-field>
                <q-field class="col q-mx-xs" style="min-width: 12em; max-width: 24em" label="Averaging count"
                    stack-label borderless dense>
                    <template #control>
                        <q-slider class="q-mt-sm" v-model.number.lazy="averagingCountNonlinear" :min="1"
                            :max="Math.pow(10000, 1 / 3)" :step="Math.pow(10000, 1 / 3) - Math.pow(10000 - 1, 1 / 3)"
                            :label-value="averagingCount" dense />
                    </template>
                    <template #after>
                        <q-input class="col-auto q-mr-sm" v-model.number.lazy="averagingCount" type="number"
                            label="# spectra" :min="1" :max="10000" stack-label dense borderless />
                    </template>
                </q-field>
                <q-input class="col-auto q-mr-sm" v-model.number.lazy="numTimeSamples" type="number" label="# time"
                    :min="1" :max="10000" required stack-label dense borderless />
                <slot></slot>
                <slot name="after"></slot>
            </div>
        </template>
    </q-splitter>
</template>
