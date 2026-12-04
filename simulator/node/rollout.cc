#include <node_api.h>

#include <string>

extern "C" {
void* chrono_rollout_open(const char* input);
char* chrono_rollout_call(void* game, const char* input);
void chrono_rollout_close(void* game);
void chrono_rollout_free(char* value);
}

namespace {

struct Handle {
    void* game;
    void close() {
        if (game) chrono_rollout_close(game);
        game = nullptr;
    }
    ~Handle() { close(); }
};

bool read_string(napi_env env, napi_value value, std::string& text) {
    size_t length = 0;
    if (napi_get_value_string_utf8(env, value, nullptr, 0, &length) != napi_ok) return false;
    text.resize(length + 1);
    return napi_get_value_string_utf8(env, value, text.data(), text.size(), nullptr) == napi_ok;
}

napi_value argument_error(napi_env env) {
    napi_throw_type_error(env, nullptr, "Invalid native rollout arguments");
    return nullptr;
}

napi_value open(napi_env env, napi_callback_info info) {
    size_t count = 1;
    napi_value arg, result;
    std::string text;
    if (napi_get_cb_info(env, info, &count, &arg, nullptr, nullptr) != napi_ok ||
        count != 1 || !read_string(env, arg, text)) return argument_error(env);
    auto* handle = new Handle{chrono_rollout_open(text.c_str())};
    if (napi_create_external(env, handle, [](napi_env, void* data, void*) {
        delete static_cast<Handle*>(data);
    }, nullptr, &result) != napi_ok) {
        delete handle;
        return argument_error(env);
    }
    return result;
}

napi_value call(napi_env env, napi_callback_info info) {
    size_t count = 2;
    napi_value args[2], result;
    void* data = nullptr;
    std::string text;
    if (napi_get_cb_info(env, info, &count, args, nullptr, nullptr) != napi_ok || count != 2 ||
        napi_get_value_external(env, args[0], &data) != napi_ok || !data ||
        !read_string(env, args[1], text)) return argument_error(env);
    auto* handle = static_cast<Handle*>(data);
    if (!handle->game) return argument_error(env);
    char* response = chrono_rollout_call(handle->game, text.c_str());
    const auto status = napi_create_string_utf8(env, response, NAPI_AUTO_LENGTH, &result);
    chrono_rollout_free(response);
    return status == napi_ok ? result : argument_error(env);
}

napi_value close(napi_env env, napi_callback_info info) {
    size_t count = 1;
    napi_value arg, result;
    void* data = nullptr;
    if (napi_get_cb_info(env, info, &count, &arg, nullptr, nullptr) != napi_ok || count != 1 ||
        napi_get_value_external(env, arg, &data) != napi_ok || !data) return argument_error(env);
    static_cast<Handle*>(data)->close();
    return napi_get_undefined(env, &result) == napi_ok ? result : argument_error(env);
}

}  // namespace

NAPI_MODULE_INIT() {
    const napi_property_descriptor properties[] = {
        {"open", nullptr, open, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"call", nullptr, call, nullptr, nullptr, nullptr, napi_default, nullptr},
        {"close", nullptr, close, nullptr, nullptr, nullptr, napi_default, nullptr},
    };
    return napi_define_properties(env, exports, 3, properties) == napi_ok ? exports : nullptr;
}
