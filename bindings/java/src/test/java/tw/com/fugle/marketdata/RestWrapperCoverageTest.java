package tw.com.fugle.marketdata;

import static org.junit.jupiter.api.Assertions.*;

import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import org.junit.jupiter.api.Test;
import tw.com.fugle.marketdata.generated.FutOptClientInterface;
import tw.com.fugle.marketdata.generated.OddLotParams;
import tw.com.fugle.marketdata.generated.StockClientInterface;

/**
 * {@link FugleRestClient} reaches every REST method of the generated client
 * (#501): the wrappers are written by hand, so an endpoint or a parameter
 * added to the generated client is easy to miss here. Compares signatures
 * only, so it needs no native library.
 */
public class RestWrapperCoverageTest {

    @Test
    void stockReachesEveryGeneratedMethod() {
        assertEquals(List.of(), missing(StockClientInterface.class, FugleRestClient.StockClientWrapper.class));
    }

    @Test
    void futoptReachesEveryGeneratedMethod() {
        assertEquals(List.of(), missing(FutOptClientInterface.class, FugleRestClient.FutOptClientWrapper.class));
    }

    /** A generated method with only a sync form is noticed too (#509). */
    @Test
    void aSyncOnlyMethodIsNotMissed() {
        interface Generated {
            String newEndpointSync(String symbol, OddLotParams params);
        }
        assertEquals(
                List.of("String StockIntradayClientWrapper.getNewEndpoint(String, OddLotParams)",
                        "String StockIntradayClientWrapper.getNewEndpoint(String)"),
                missingMethods(Generated.class, FugleRestClient.StockIntradayClientWrapper.class));
    }

    /** What the wrapper lacks, over every sub-client ({@code intraday()}, ...) of the generated one. */
    private static List<String> missing(Class<?> generated, Class<?> wrapper) {
        List<String> missing = new ArrayList<>();
        int subClients = 0;
        for (Method accessor : generated.getDeclaredMethods()) {
            Class<?> client = accessor.getReturnType();
            if (!client.getSimpleName().endsWith("Client")) {
                continue; // baseUrl()
            }
            subClients++;
            Method wrapped = find(wrapper, accessor.getName());
            if (wrapped == null) {
                missing.add(wrapper.getSimpleName() + "." + accessor.getName() + "()");
            } else {
                // The generated client itself lacks every getXAsync (#506).
                missing.addAll(missingMethods(client, wrapped.getReturnType()));
            }
        }
        missing.sort(null);
        assertTrue(subClients > 0, "no sub-clients found in " + generated);
        return missing;
    }

    /**
     * The generated {@code getX(..., params)} (async) and
     * {@code xSync(..., params)} are {@code getXAsync} and {@code getX} in a
     * wrapper, each also without the params. Both forms are checked, so one
     * generated without the other is not missed (#509).
     */
    private static List<String> missingMethods(Class<?> generated, Class<?> wrapper) {
        List<String> missing = new ArrayList<>();
        int endpoints = 0;
        for (Method method : generated.getDeclaredMethods()) {
            boolean async = method.getReturnType() == CompletableFuture.class;
            if (!Modifier.isPublic(method.getModifiers()) || !(async || method.getReturnType() == String.class)) {
                continue; // not an endpoint, e.g. close()
            }
            String name = method.getName();
            Class<?>[] all = method.getParameterTypes();
            if (async && name.startsWith("get")) {
                requireOverloads(missing, wrapper, CompletableFuture.class, name + "Async", all);
            } else if (!async && name.endsWith("Sync")) {
                String base = name.substring(0, name.length() - "Sync".length());
                requireOverloads(missing, wrapper, String.class,
                        "get" + Character.toUpperCase(base.charAt(0)) + base.substring(1), all);
            } else {
                // Neither form: this test would not notice it missing.
                missing.add("unrecognised " + generated.getSimpleName() + "." + name);
            }
            endpoints++;
        }
        assertTrue(endpoints > 0, "no REST methods found in " + generated);
        return missing;
    }

    /** The method with all of its parameters, and without the optional record. */
    private static void requireOverloads(
            List<String> missing, Class<?> wrapper, Class<?> returns, String name, Class<?>... all) {
        require(missing, wrapper, returns, name, all);
        if (all.length > 0 && all[all.length - 1].getSimpleName().endsWith("Params")) {
            require(missing, wrapper, returns, name, Arrays.copyOf(all, all.length - 1));
        }
    }

    private static void require(
            List<String> missing, Class<?> wrapper, Class<?> returns, String name, Class<?>... parameters) {
        Method found = find(wrapper, name, parameters);
        if (found == null || found.getReturnType() != returns) {
            List<String> types = Arrays.stream(parameters).map(Class::getSimpleName).toList();
            missing.add(returns.getSimpleName() + " " + wrapper.getSimpleName() + "." + name
                    + "(" + String.join(", ", types) + ")");
        }
    }

    private static Method find(Class<?> type, String name, Class<?>... parameters) {
        try {
            return type.getMethod(name, parameters);
        } catch (NoSuchMethodException e) {
            return null;
        }
    }
}
