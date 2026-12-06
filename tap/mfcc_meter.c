/* Pass-through peak tap. PipeWire runs this before the source mute,
   so the meters still move when the desktop microphone is muted.
   The samples written onward are the samples that came in. */

#include <fcntl.h>
#include <math.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

typedef float LADSPA_Data;
typedef int LADSPA_Properties;
typedef int LADSPA_PortDescriptor;
typedef int LADSPA_PortRangeHintDescriptor;
typedef void *LADSPA_Handle;

typedef struct _LADSPA_PortRangeHint {
    LADSPA_PortRangeHintDescriptor HintDescriptor;
    LADSPA_Data LowerBound;
    LADSPA_Data UpperBound;
} LADSPA_PortRangeHint;

typedef struct _LADSPA_Descriptor {
    unsigned long UniqueID;
    const char *Label;
    LADSPA_Properties Properties;
    const char *Name;
    const char *Maker;
    const char *Copyright;
    unsigned long PortCount;
    const LADSPA_PortDescriptor *PortDescriptors;
    const char *const *PortNames;
    const LADSPA_PortRangeHint *PortRangeHints;
    void *ImplementationData;
    LADSPA_Handle (*instantiate)(const struct _LADSPA_Descriptor *Descriptor, unsigned long SampleRate);
    void (*connect_port)(LADSPA_Handle Instance, unsigned long Port, LADSPA_Data *DataLocation);
    void (*activate)(LADSPA_Handle Instance);
    void (*run)(LADSPA_Handle Instance, unsigned long SampleCount);
    void (*run_adding)(LADSPA_Handle Instance, unsigned long SampleCount);
    void (*set_run_adding_gain)(LADSPA_Handle Instance, LADSPA_Data Gain);
    void (*deactivate)(LADSPA_Handle Instance);
    void (*cleanup)(LADSPA_Handle Instance);
} LADSPA_Descriptor;

#define LADSPA_PORT_INPUT 0x1
#define LADSPA_PORT_OUTPUT 0x2
#define LADSPA_PORT_AUDIO 0x8
#define LADSPA_PROPERTY_HARD_RT_CAPABLE 0x4

#define MFCC_PEAK_MAGIC 0x4D464343u
#define MFCC_CHANNELS 4

struct mfcc_peaks {
    uint32_t magic;
    uint32_t seq;
    float peak[MFCC_CHANNELS];
    uint32_t rate;
    uint32_t reserved;
};

struct meter {
    unsigned long rate;
    float *in[MFCC_CHANNELS];
    float *out[MFCC_CHANNELS];
    float held[MFCC_CHANNELS];
    float decay_step;
    struct mfcc_peaks *shm;
};

static const char *const port_names[MFCC_CHANNELS * 2] = {
    "in0", "in1", "in2", "in3", "out0", "out1", "out2", "out3",
};

static const LADSPA_PortDescriptor port_descriptors[MFCC_CHANNELS * 2] = {
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO, LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO, LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO, LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO, LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
};

static const LADSPA_PortRangeHint port_hints[MFCC_CHANNELS * 2];

static LADSPA_Handle instantiate(const LADSPA_Descriptor *descriptor, unsigned long sample_rate) {
    (void)descriptor;
    struct meter *meter = calloc(1, sizeof(*meter));
    if (meter == NULL) {
        return NULL;
    }
    if (sample_rate < 1000) {
        sample_rate = 48000;
    }
    meter->rate = sample_rate;
    meter->decay_step = expf(-1.0f / (0.35f * (float)sample_rate));
    int fd = shm_open("/minifuse-control-peaks", O_CREAT | O_RDWR, 0600);
    if (fd >= 0) {
        if (ftruncate(fd, sizeof(struct mfcc_peaks)) == 0) {
            void *mapped = mmap(NULL, sizeof(struct mfcc_peaks), PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
            if (mapped != MAP_FAILED) {
                meter->shm = mapped;
                meter->shm->magic = MFCC_PEAK_MAGIC;
                meter->shm->rate = (uint32_t)sample_rate;
            }
        }
        close(fd);
    }
    return meter;
}

static void connect_port(LADSPA_Handle instance, unsigned long port, LADSPA_Data *data) {
    struct meter *meter = instance;
    if (port < MFCC_CHANNELS) {
        meter->in[port] = data;
    } else if (port < MFCC_CHANNELS * 2) {
        meter->out[port - MFCC_CHANNELS] = data;
    }
}

static void activate(LADSPA_Handle instance) {
    struct meter *meter = instance;
    memset(meter->held, 0, sizeof(meter->held));
}

static void publish(struct meter *meter) {
    struct mfcc_peaks *shm = meter->shm;
    if (shm == NULL) {
        return;
    }
    __atomic_add_fetch(&shm->seq, 1, __ATOMIC_RELEASE);
    for (int channel = 0; channel < MFCC_CHANNELS; channel++) {
        shm->peak[channel] = meter->held[channel];
    }
    shm->magic = MFCC_PEAK_MAGIC;
    shm->rate = (uint32_t)meter->rate;
    __atomic_add_fetch(&shm->seq, 1, __ATOMIC_RELEASE);
}

static void run(LADSPA_Handle instance, unsigned long sample_count) {
    struct meter *meter = instance;
    float decay = 1.0f;
    if (sample_count > 0 && meter->decay_step > 0.0f) {
        decay = powf(meter->decay_step, (float)sample_count);
    }
    for (int channel = 0; channel < MFCC_CHANNELS; channel++) {
        float *in = meter->in[channel];
        float *out = meter->out[channel];
        float max = 0.0f;
        if (in != NULL && out != NULL) {
            for (unsigned long index = 0; index < sample_count; index++) {
                float sample = in[index];
                out[index] = sample;
                float mag = sample < 0.0f ? -sample : sample;
                if (mag > max) {
                    max = mag;
                }
            }
        }
        if (max >= meter->held[channel]) {
            meter->held[channel] = max;
        } else {
            meter->held[channel] *= decay;
        }
    }
    publish(meter);
}

static void cleanup(LADSPA_Handle instance) {
    struct meter *meter = instance;
    if (meter->shm != NULL) {
        munmap(meter->shm, sizeof(struct mfcc_peaks));
    }
    free(meter);
}

static const LADSPA_Descriptor descriptor = {
    48010,
    "mfcc_meter",
    LADSPA_PROPERTY_HARD_RT_CAPABLE,
    "MiniFuse Control Meter",
    "MiniFuse Control",
    "None",
    MFCC_CHANNELS * 2,
    port_descriptors,
    port_names,
    port_hints,
    NULL,
    instantiate,
    connect_port,
    activate,
    run,
    NULL,
    NULL,
    NULL,
    cleanup,
};

const LADSPA_Descriptor *ladspa_descriptor(unsigned long index) {
    return index == 0 ? &descriptor : NULL;
}
