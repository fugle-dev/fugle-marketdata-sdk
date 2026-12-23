// WebSocket 串流範例 - 即時行情
//
// 編譯方式見 bindings/cpp/README.md。執行 (30 秒後自動結束):
//   export FUGLE_API_KEY='your-api-key'
//   ./websocket_example                       # 股票 2330
//   ./websocket_example futopt <期貨合約>     # 代號用 rest_example 查詢

#include "marketdata_uniffi.hpp"

#include <chrono>
#include <cstdlib>
#include <exception>
#include <iostream>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <thread>

using namespace marketdata_uniffi;

// SDK 在自己的執行緒呼叫這些方法。處理太久會讓訊息排隊，佇列滿了就會丟棄訊息。
class PrintingListener : public WebSocketListener {
public:
    void on_connected() override { print("已連線，等待驗證"); }
    void on_authenticated(std::optional<std::string>) override { print("驗證成功"); }
    void on_unauthenticated(std::optional<std::string> data_json) override {
        print("驗證失敗: " + data_json.value_or(""));
    }
    void on_message(const StreamMessage &message) override {
        if (message.event == "data" || message.event == "snapshot") {
            print(message.symbol.value_or("") + " " + message.data_json.value_or(""));
        }
    }
    // 連線的錯誤，以及上面任一方法丟出的例外 (代碼 3004)
    void on_error(const ErrorInfo &error) override {
        print("錯誤 " + std::to_string(error.code) + ": " + error.message);
    }
    void on_disconnected(bool will_reconnect) override { print(will_reconnect ? "斷線，將自動重連" : "已斷線"); }
    void on_reconnecting(uint32_t attempt) override { print("第 " + std::to_string(attempt) + " 次重連"); }
    void on_reconnect_failed(uint32_t) override { print("重連失敗，不再嘗試"); }
    void on_messages_dropped(uint64_t count) override { print("處理不及，丟棄 " + std::to_string(count) + " 則訊息"); }

private:
    void print(const std::string &line) {
        std::lock_guard<std::mutex> lock(mutex_);
        std::cout << line << std::endl;
    }
    std::mutex mutex_;
};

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
        // 1. 建立 client；listener 不可為 nullptr
        auto client = WebSocketClient::new_with_endpoint(
            api_key, std::make_shared<PrintingListener>(),
            futopt ? WebSocketEndpoint::kFutOpt : WebSocketEndpoint::kStock);

        // 2. 連線，驗證成功後才會返回
        client->connect_sync();

        // 3. 訂閱成交明細，一次可以訂多檔
        client->subscribe_sync("trades", {futopt ? argv[2] : "2330"}, std::nullopt);

        std::this_thread::sleep_for(std::chrono::seconds(30));

        // 4. 斷線，等 listener 處理完剩下的事件才返回
        client->disconnect_sync();
    } catch (const MarketDataError &e) {
        std::cerr << "錯誤 " << e.info.code << ": " << e.what() << '\n';
        return EXIT_FAILURE;
    } catch (const std::exception &e) {
        std::cerr << "非預期的錯誤: " << e.what() << '\n';
        return EXIT_FAILURE;
    }
    return EXIT_SUCCESS;
}
