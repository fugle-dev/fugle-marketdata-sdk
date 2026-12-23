package tw.com.fugle.marketdata;

import static org.junit.jupiter.api.Assertions.*;

import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import org.junit.jupiter.api.Test;
import tw.com.fugle.marketdata.generated.FutOptClientInterface;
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
            } else if (wrapped.getReturnType() != client) {
                missing.addAll(missingMethods(client, wrapped.getReturnType()));
            } // else the generated client itself, which has all of them
        }
        assertTrue(subClients > 0, "no sub-clients found in " + generated);
        return missing;
    }

    /**
     * The generated {@code getX(..., params)} (async) is {@code getX} and
     * {@code getXAsync} in a wrapper, each also without the params.
     */
    private static List<String> missingMethods(Class<?> generated, Class<?> wrapper) {
        List<String> missing = new ArrayList<>();
        int endpoints = 0;
        for (Method method : generated.getDeclaredMethods()) {
            if (!method.getName().startsWith("get") || method.getReturnType() != CompletableFuture.class) {
                continue;
            }
            endpoints++;
            Class<?>[] all = method.getParameterTypes();
            List<Class<?>[]> overloads = new ArrayList<>(List.<Class<?>[]>of(all));
            if (all.length > 0 && all[all.length - 1].getSimpleName().endsWith("Params")) {
                overloads.add(Arrays.copyOf(all, all.length - 1));
            }
            for (Class<?>[] parameters : overloads) {
                require(missing, wrapper, String.class, method.getName(), parameters);
                require(missing, wrapper, CompletableFuture.class, method.getName() + "Async", parameters);
            }
        }
        assertTrue(endpoints > 0, "no REST methods found in " + generated);
        return missing;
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
