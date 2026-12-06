/* Loads steamclient64.dll like steam_api64. */
#include <windows.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef void *(*create_fn)(const char *, int *);
typedef int (*pipe_fn)(void *);
typedef int (*user_fn)(void *, int);
typedef void *(*iface_fn)(void *, int, int, const char *);
typedef struct { uint8_t raw[8]; } steam_id_t;
/* MSVC member returns: hidden pointer. */
typedef steam_id_t *(*steam_id_fn)(void *, steam_id_t *);

/* Pack 8, as Valve's Windows headers. */
typedef struct {
    int32_t user;
    int32_t callback;
    uint8_t *param;
    int32_t param_size;
} callback_msg_t;
typedef bool (*post_fn)(int, int, const uint8_t *, int);
typedef bool (*get_cb_fn)(int, callback_msg_t *);
typedef void (*free_cb_fn)(int);

static void *slot(void *obj, int index) {
    return (*(void ***)obj)[index];
}

/* Same test as SteamAPI_IsSteamRunning. */
static int steam_running(void) {
    DWORD pid = 0, len = sizeof pid, code = 0;
    if (RegGetValueA(HKEY_CURRENT_USER, "Software\\Valve\\Steam\\ActiveProcess", "pid",
                     RRF_RT_REG_DWORD, NULL, &pid, &len) != ERROR_SUCCESS)
        return 0;
    HANDLE p = OpenProcess(PROCESS_QUERY_INFORMATION, FALSE, pid);
    if (!p)
        return 0;
    int alive = GetExitCodeProcess(p, &code) && code == STILL_ACTIVE;
    CloseHandle(p);
    return alive;
}

/* argv: dll, slot indices, exit code. */
int main(int argc, char **argv) {
    if (argc < 8) {
        fprintf(stderr, "usage: dll pipe user getuser steamid post exit\n");
        return 90;
    }
    int i_pipe = atoi(argv[2]), i_user = atoi(argv[3]);
    int i_get_user = atoi(argv[4]), i_steam_id = atoi(argv[5]);
    int post_hooks = atoi(argv[6]), ok_code = atoi(argv[7]);
    setvbuf(stdout, NULL, _IONBF, 0);
    printf("steam_running=%d\n", steam_running());

    HMODULE lib = LoadLibraryA(argv[1]);
    if (!lib) {
        printf("load_error=%lu\n", GetLastError());
        return 91;
    }
    create_fn create = (create_fn)GetProcAddress(lib, "CreateInterface");
    if (!create)
        return 92;
    int rc = -1;
    void *client = create("SteamClient020", &rc);
    printf("client=%d rc=%d\n", client != NULL, rc);
    if (!client)
        return 93;
    int pipe = ((pipe_fn)slot(client, i_pipe))(client);
    int user = ((user_fn)slot(client, i_user))(client, pipe);
    printf("pipe=%d user=%d\n", pipe, user);
    if (user == 0)
        return ok_code;

    void *su = ((iface_fn)slot(client, i_get_user))(client, user, pipe, "SteamUser021");
    if (!su)
        return 94;
    steam_id_t id;
    memset(&id, 0xAA, sizeof id);
    steam_id_t *back = ((steam_id_fn)slot(su, i_steam_id))(su, &id);
    uint64_t sid;
    memcpy(&sid, id.raw, 8);
    printf("steam_id=%llu same_ptr=%d\n", (unsigned long long)sid, back == &id);

    if (post_hooks) {
        post_fn post = (post_fn)GetProcAddress(lib, "Aureliaworks_TestPostCallback");
        get_cb_fn get = (get_cb_fn)GetProcAddress(lib, "Steam_BGetCallback");
        free_cb_fn release = (free_cb_fn)GetProcAddress(lib, "Steam_FreeLastCallback");
        if (!post || !get || !release)
            return 95;
        const uint8_t data[5] = {1, 2, 3, 4, 5};
        post(pipe, 4321, data, 5);
        callback_msg_t msg;
        memset(&msg, 0xAA, sizeof msg);
        bool got = get(pipe, &msg);
        printf("callback=%d id=%d size=%d byte4=%d\n", got, msg.callback, msg.param_size,
               got ? msg.param[4] : -1);
        if (got)
            release(pipe);
    }
    return ok_code;
}
