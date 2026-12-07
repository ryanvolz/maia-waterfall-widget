<script setup>
import { useDialogPluginComponent } from "quasar";
import { ref } from "vue";

const props = defineProps({
    numFreqSamples: { type: Number, required: true },
    numTimeSamples: { type: Number, required: true },
    rangeMaxDb: { type: Number, required: true },
    rangeMinDb: { type: Number, required: true },
    toolbarHeight: { type: Number, required: true },
    toolbarMaxHeight: { type: Number, required: true },
});

defineEmits([...useDialogPluginComponent.emits]);

const { dialogRef, onDialogHide, onDialogOK, onDialogCancel } = useDialogPluginComponent();

// Edit a local copy so that nothing is applied unless the dialog is closed with OK
const config = ref({ ...props });

const isNumber = (val) => (typeof val === "number" && Number.isFinite(val)) || "Must be a number";
const isPositiveInteger = (val) => (Number.isInteger(val) && val > 0) || "Must be a positive integer";
const isNonNegative = (val) => (typeof val === "number" && val >= 0) || "Must be non-negative";

const onSubmit = () => {
    onDialogOK({ ...config.value });
};
</script>

<template>
    <q-dialog ref="dialogRef" @hide="onDialogHide">
        <q-card class="q-dialog-plugin" style="min-width: 24em">
            <q-form @submit="onSubmit">
                <q-card-section class="text-h6">Waterfall configuration</q-card-section>
                <q-card-section class="q-pt-none">
                    <div class="text-subtitle2">Shape</div>
                    <div class="row q-col-gutter-sm">
                        <q-input class="col" v-model.number="config.numFreqSamples" type="number"
                            label="# frequency samples" :min="1" :rules="[isPositiveInteger]" stack-label dense
                            autofocus />
                        <q-input class="col" v-model.number="config.numTimeSamples" type="number" label="# time samples"
                            :min="1" :rules="[isPositiveInteger]" stack-label dense />
                    </div>
                    <div class="text-subtitle2">Limits of colormap range slider [dB]</div>
                    <div class="row q-col-gutter-sm">
                        <q-input class="col" v-model.number="config.rangeMinDb" type="number" label="Min"
                            :rules="[isNumber, (val) => val < config.rangeMaxDb || 'Must be less than max']" stack-label
                            dense />
                        <q-input class="col" v-model.number="config.rangeMaxDb" type="number" label="Max"
                            :rules="[isNumber, (val) => val > config.rangeMinDb || 'Must be greater than min']"
                            stack-label dense />
                    </div>
                    <div class="text-subtitle2">Toolbar size [px]</div>
                    <div class="row q-col-gutter-sm">
                        <q-input class="col" v-model.number="config.toolbarHeight" type="number" label="Height" :min="0"
                            :max="config.toolbarMaxHeight"
                            :rules="[isNonNegative, (val) => val <= config.toolbarMaxHeight || 'Must not exceed max height']"
                            stack-label dense />
                        <q-input class="col" v-model.number="config.toolbarMaxHeight" type="number" label="Max height"
                            :min="0" :rules="[isNonNegative]" stack-label dense />
                    </div>
                </q-card-section>
                <q-card-actions align="right">
                    <q-btn flat color="primary" label="Cancel" @click="onDialogCancel" />
                    <q-btn flat color="primary" label="OK" type="submit" />
                </q-card-actions>
            </q-form>
        </q-card>
    </q-dialog>
</template>
