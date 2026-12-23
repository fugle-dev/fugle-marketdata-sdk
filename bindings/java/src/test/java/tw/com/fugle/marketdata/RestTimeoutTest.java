package tw.com.fugle.marketdata;

import static org.junit.jupiter.api.Assertions.*;

import java.time.Duration;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.ValueSource;

/** {@code requestTimeout} of the REST client builder (#444). */
public class RestTimeoutTest {

    private static FugleRestClient.Builder builder() {
        return FugleRestClient.builder().apiKey("k");
    }

    @ParameterizedTest
    @ValueSource(strings = {"PT0S", "PT-1S", "PT-0.000000001S", "PT0.000999999S", "PT-2562047788015215H"})
    void belowOneMillisecondIsConfigError(String timeout) {
        NativeLibrary.assumeAvailable();

        FugleException ex = assertThrows(
                FugleException.class, () -> builder().requestTimeout(Duration.parse(timeout)).build());
        assertEquals(Integer.valueOf(1004), ex.getCode());
    }

    @Test
    void theLimitsAndNullAreAccepted() {
        NativeLibrary.assumeAvailable();

        for (Duration timeout : new Duration[] {Duration.ofMillis(1), Duration.ofSeconds(Long.MAX_VALUE), null}) {
            try (FugleRestClient client = builder().requestTimeout(timeout).build()) {
                assertNotNull(client.stock());
            }
        }
    }
}
