<script setup>
import { useQuasar } from "quasar";
import { computed, ref, useTemplateRef, watch } from "vue";

import Waterfall from "./Waterfall.vue";
import WaterfallConfigDialog from "./WaterfallConfigDialog.vue";

const $q = useQuasar();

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
const spectrumUrl = defineModel("spectrumUrl", { type: String, default: null });
const spectrumVisible = defineModel("spectrumVisible", { type: Boolean });
const toolbarHeight = defineModel("toolbarHeight", { type: Number, default: 40 });
const toolbarMaxHeight = defineModel("toolbarMaxHeight", { type: Number, default: 40 });
const waterfallVisible = defineModel("waterfallVisible", { type: Boolean });

// Update waterfall configuration from session storage if available
if ($q.sessionStorage.hasItem("rangeMaxDb")) {
    rangeMaxDb.value = $q.sessionStorage.getItem("rangeMaxDb");
}
if ($q.sessionStorage.hasItem("rangeMinDb")) {
    rangeMinDb.value = $q.sessionStorage.getItem("rangeMinDb");
}
if ($q.sessionStorage.hasItem("toolbarHeight")) {
    toolbarHeight.value = $q.sessionStorage.getItem("toolbarHeight");
}
if ($q.sessionStorage.hasItem("toolbarMaxHeight")) {
    toolbarMaxHeight.value = $q.sessionStorage.getItem("toolbarMaxHeight");
}

// Persist waterfall configuration to session storage when it changes
watch(rangeMaxDb, (newVal) => $q.sessionStorage.setItem("rangeMaxDb", newVal));
watch(rangeMinDb, (newVal) => $q.sessionStorage.setItem("rangeMinDb", newVal));
watch(toolbarHeight, (newVal) => $q.sessionStorage.setItem("toolbarHeight", newVal));
watch(toolbarMaxHeight, (newVal) => $q.sessionStorage.setItem("toolbarMaxHeight", newVal));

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

const openConfigDialog = () => {
    $q.dialog({
        component: WaterfallConfigDialog,
        componentProps: {
            numFreqSamples: numFreqSamples.value,
            numTimeSamples: numTimeSamples.value,
            rangeMaxDb: rangeMaxDb.value,
            rangeMinDb: rangeMinDb.value,
            toolbarHeight: toolbarHeight.value,
            toolbarMaxHeight: toolbarMaxHeight.value,
        },
    }).onOk((config) => {
        numFreqSamples.value = config.numFreqSamples;
        numTimeSamples.value = config.numTimeSamples;
        rangeMaxDb.value = config.rangeMaxDb;
        rangeMinDb.value = config.rangeMinDb;
        toolbarMaxHeight.value = config.toolbarMaxHeight;
        toolbarHeight.value = config.toolbarHeight;
    });
}

const waterfallRefreshCounter = ref(0);
const forceRerender = () => {
    waterfallRefreshCounter.value += 1;
}
watch(numFreqSamples, forceRerender, { flush: "post" });
watch(numTimeSamples, forceRerender, { flush: "post" });

const waterfallRef = useTemplateRef("waterfall");

const put_spectrum = (args) => {
    return waterfallRef.value.put_spectrum(args);
}

defineExpose({ put_spectrum });
</script>

<template>
    <q-splitter v-model="toolbarHeight" horizontal reverse unit="px" :limits="[0, toolbarMaxHeight]"
        before-class="column no-wrap">
        <template #before>
            <Waterfall ref="waterfall" :key="waterfallRefreshCounter" class="fit col"
                v-model:averaging-count="averagingCount" v-model:center-freq-hz="centerFreqHz"
                v-model:colormap="colormap" v-model:max-db="maxDb" v-model:min-db="minDb"
                v-model:num-freq-samples="numFreqSamples" v-model:num-time-samples="numTimeSamples"
                v-model:sample-rate-hz="sampleRateHz" v-model:spectrum-rate-hz="spectrumRateHz"
                v-model:spectrum-visible="spectrumVisible" v-model:spectrum-url="spectrumUrl"
                v-model:waterfall-visible="waterfallVisible" />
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
                <q-btn class="col-auto self-center" icon="settings" color="primary" flat round dense @click="openConfigDialog">
                    <q-tooltip cursor-position delay="1000" anchor="center" self="bottom">Configure
                        waterfall</q-tooltip>
                </q-btn>
                <slot></slot>
                <slot name="after"></slot>
            </div>
        </template>
    </q-splitter>
</template>
