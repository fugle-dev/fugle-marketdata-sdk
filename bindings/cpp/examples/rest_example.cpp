// REST 範例 - 查詢、錯誤處理與逾時設定
//
// 編譯方式見 bindings/cpp/README.md。執行:
//   export FUGLE_API_KEY='your-api-key'
//   ./rest_example               # 股票，並列出目前的台指期合約
//   ./rest_example <期貨合約>    # 再查該合約的報價，代號取自上面列出的 symbol
//
// 每個方法都回傳伺服器的 JSON 字串，請用慣用的 JSON 函式庫解析。

#include "marketdata_uniffi.hpp"

#include <cstdlib>
#include <exception>
#include <iostream>
#include <optional>
#include <string>

using namespace marketdata_uniffi;

int main(int argc, char **argv) {
    const char *api_key = std::getenv("FUGLE_API_KEY");
    if (api_key == nullptr || *api_key == '\0') {
        std::cerr << "請設定 FUGLE_API_KEY 環境變數\n";
        return EXIT_FAILURE;
    }

    try {
        // 1. 建立 client，每次查詢最多 10 秒 (不設定時為 30 秒)
        auto client = new_rest_client_with_options(CredentialsRecord{.api_key = api_key},
                                                   RestClientOptionsRecord{.request_timeout_ms = 10000});

        // 2. 股票：不需要的選項傳 std::nullopt，或只填要用的欄位
        auto stock = client->stock()->intraday();
        std::cout << "2330 報價:\n" << stock->quote_sync("2330", std::nullopt) << "\n\n";
        std::cout << "2330 最近 5 筆成交:\n" << stock->trades_sync("2330", StockTradesParams{.limit = 5}) << "\n\n";

        // 3. 期貨：合約每月到期，所以先查目前有哪些合約，不要把代號寫死
        auto futopt = client->futopt()->intraday();
        std::cout << "目前的台指期合約:\n"
                  << futopt->tickers_sync("FUTURE", FutOptTickersParams{.product = "TXF", .is_spread = false})
                  << "\n\n";
        if (argc > 1) {
            std::cout << argv[1] << " 報價:\n" << futopt->quote_sync(argv[1], std::nullopt) << "\n";
        }
    } catch (const market_data_error::RateLimitError &e) {
        // 4. 可以只接某一種錯誤 ...
        auto retry_after = e.info.headers.find("retry-after");
        std::cerr << "查詢太頻繁，請稍後再試"
                  << (retry_after == e.info.headers.end() ? "" : " (秒): " + retry_after->second) << '\n';
        return EXIT_FAILURE;
    } catch (const MarketDataError &e) {
        // ... 或用基底類別接 SDK 的所有錯誤，錯誤代碼見 docs/errors.md
        std::cerr << "錯誤 " << e.info.code << ": " << e.what() << '\n';
        if (e.info.status) {
            std::cerr << "HTTP " << *e.info.status << ' ' << e.info.body.value_or("") << '\n';
        }
        return EXIT_FAILURE;
    } catch (const std::exception &e) {
        std::cerr << "非預期的錯誤: " << e.what() << '\n';
        return EXIT_FAILURE;
    }
    return EXIT_SUCCESS;
}
