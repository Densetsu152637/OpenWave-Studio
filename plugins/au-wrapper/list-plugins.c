// ow-clap-list <name.clap>...: loads each CLAP and prints one line per plugin in it,
// "<bundle name>|<CLAP id>|<first feature>". A .clap is a bundle folder on macOS, else a file.
#include <clap/clap.h>
#include <dlfcn.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>

static int list(const char *path) {
    const char *base = strrchr(path, '/');
    base = base ? base + 1 : path;
    char name[512];
    char binary[4096];
    const size_t length = strlen(base);
    if (length <= 5 || length >= sizeof name || strcmp(base + length - 5, ".clap") != 0) {
        fprintf(stderr, "%s: not a .clap\n", path);
        return 1;
    }
    memcpy(name, base, length - 5);
    name[length - 5] = '\0';

    struct stat info;
    if (stat(path, &info) != 0) {
        perror(path);
        return 1;
    }
    const int written = S_ISDIR(info.st_mode)
                            ? snprintf(binary, sizeof binary, "%s/Contents/MacOS/%s", path, name)
                            : snprintf(binary, sizeof binary, "%s", path);
    if (written < 0 || (size_t)written >= sizeof binary) {
        fprintf(stderr, "%s: path too long\n", path);
        return 1;
    }

    // Never closed: the process ends soon, and a plugin may not survive unloading.
    void *library = dlopen(binary, RTLD_NOW | RTLD_LOCAL);
    if (!library) {
        fprintf(stderr, "%s\n", dlerror());
        return 1;
    }
    const clap_plugin_entry_t *entry = (const clap_plugin_entry_t *)dlsym(library, "clap_entry");
    if (!entry || !entry->init(path)) {
        fprintf(stderr, "%s: no usable clap_entry\n", path);
        return 1;
    }
    const clap_plugin_factory_t *factory =
        (const clap_plugin_factory_t *)entry->get_factory(CLAP_PLUGIN_FACTORY_ID);
    const uint32_t count = factory ? factory->get_plugin_count(factory) : 0;
    int failed = count == 0;
    if (failed) fprintf(stderr, "%s: no plugins\n", path);
    for (uint32_t i = 0; i < count; ++i) {
        const clap_plugin_descriptor_t *plugin = factory->get_plugin_descriptor(factory, i);
        if (!plugin || !plugin->features || !plugin->features[0]) {
            fprintf(stderr, "%s: plugin %u has no descriptor or features\n", path, i);
            failed = 1;
            continue;
        }
        printf("%s|%s|%s\n", name, plugin->id, plugin->features[0]);
    }
    entry->deinit();
    return failed;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: ow-clap-list <name.clap>...\n");
        return 2;
    }
    int failed = 0;
    for (int i = 1; i < argc; ++i) failed |= list(argv[i]);
    return failed;
}
