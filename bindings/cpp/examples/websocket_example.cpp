// WebSocket 串流範例 - 即時行情
//
// 編譯方式見 bindings/cpp/README.md。執行 (30 秒後自動結束):
//   export FUGLE_API_KEY='your-api-key'
//   ./websocket_example                       # 股票 2330
//   ./websocket_example futopt <期貨合約>     # 代號用 rest_example 查詢

#include "fugle_marketdata.hpp"

#include <chrono>
#include <cstdlib>
#include <exception>
#include <iostream>
#include <mutex>
#include <optional>
#include <string>
#include <thread>

namespace md = fugle::marketdata;

namespace {

void print(const std::string &line) {
    static std::mutex mutex;
    std::lock_guard<std::mutex> lock(mutex);
    std::cout << line << std::endl;
}

} // namespace

int main(int argc, char **argv) {
    const char *api_key = std::getenv("FUGLE_API_KEY");
    if (api_key == nullptr || *api_key == '\0') {
        std::cerr << "請設定 FUGLE_API_KEY 環境變數\n";
        return EXIT_FAILURE;
    }
    const bool futopt = argc > 2 && std::string(argv[1]) == "futopt";
    if (argc > 1 && !futopt) {
        std::cerr << "用法: websocket_example [futopt <期貨合約>]\n";
        return EXIT_FAILURE;
    }

    try {
        // 1. 建立 client。離開作用域時會自動斷線，之後不會再有回呼
        md::WebSocketClient ws({.api_key = api_key},
                               {.endpoint = futopt ? md::Endpoint::kFutOpt : md::Endpoint::kStock});

        // 2. 設定回呼，只需要設用得到的。
        // SDK 在自己的執行緒呼叫它們，處理太久會讓訊息排隊，佇列滿了就會丟棄訊息。
        ws.on_connected([] { print("已連線，等待驗證"); })
            .on_authenticated([](const std::optional<std::string> &) { print("驗證成功"); })
            .on_unauthenticated([](const std::optional<std::string> &data_json) {
                print("驗證失敗: " + data_json.value_or(""));
            })
            .on_message([](const md::StreamMessage &message) {
                if (message.event == "data" || message.event == "snapshot") {
                    print(message.symbol.value_or("") + " " + message.data_json.value_or(""));
                } else if (message.event == "error") {
                    // 伺服器拒絕某個要求 (例如取消沒訂閱過的項目)，不會進 on_error
                    print("伺服器錯誤: " + message.error_message.value_or(message.raw));
                }
            })
            // 連線的錯誤，以及任一回呼丟出的例外 (代碼 3004)
            .on_error([](const md::ErrorInfo &error) {
                print("錯誤 " + std::to_string(error.code) + ": " + error.message);
            })
            .on_disconnected([](const md::DisconnectInfo &info) {
                print(info.will_reconnect ? "斷線，將自動重連" : "已斷線");
            })
            .on_reconnecting([](uint32_t attempt) { print("第 " + std::to_string(attempt) + " 次重連"); })
            .on_reconnect_failed([](uint32_t) { print("重連失敗，不再嘗試"); })
            .on_messages_dropped([](uint64_t count) {
                print("處理不及，丟棄 " + std::to_string(count) + " 則訊息");
            });

        // 3. 連線，驗證成功後才會返回
        ws.connect();

        // 4. 訂閱成交明細，一次可以訂多檔
        ws.subscribe("trades", {futopt ? argv[2] : "2330"});

        std::this_thread::sleep_for(std::chrono::seconds(30));

        // 5. 主動斷線才會收到 on_disconnected；直接離開作用域則不通知
        ws.disconnect();
    } catch (const md::Error &e) {
        std::cerr << "錯誤 " << e.info.code << ": " << e.what() << '\n';
        return EXIT_FAILURE;
    } catch (const std::exception &e) {
        std::cerr << "非預期的錯誤: " << e.what() << '\n';
        return EXIT_FAILURE;
    }
    return EXIT_SUCCESS;
}
