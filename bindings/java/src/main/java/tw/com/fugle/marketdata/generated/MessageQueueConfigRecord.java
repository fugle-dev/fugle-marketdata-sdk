package tw.com.fugle.marketdata.generated;


import java.util.List;
import java.util.Map;
import java.nio.ByteBuffer;
import java.util.Objects;
/**
 * Message queue configuration record for FFI
 *
 * `buffer` is 0 for the default (4096); `max_age_ms` is 0 for no age limit.
 */
public class MessageQueueConfigRecord {
    /**
     * What happens to new messages while `buffer` are unread
     */
    private MessageOverflowRecord overflow;
    /**
     * Unread messages held (default 4096; 0 means default)
     */
    private Integer buffer;
    /**
     * Unread messages that have waited longer than this many milliseconds
     * are dropped when the next message arrives, whatever `overflow` is
     * (0: no limit). Bindings validate their own setting and pass 0 only
     * when it is unset.
     */
    private Long maxAgeMs;

    public MessageQueueConfigRecord(
        MessageOverflowRecord overflow, 
        Integer buffer, 
        Long maxAgeMs
    ) {
        
        this.overflow = overflow;
        
        this.buffer = buffer;
        
        this.maxAgeMs = maxAgeMs;
    }
    
    public MessageOverflowRecord overflow() {
        return this.overflow;
    }
    
    public Integer buffer() {
        return this.buffer;
    }
    
    public Long maxAgeMs() {
        return this.maxAgeMs;
    }
    public void setOverflow(MessageOverflowRecord overflow) {
        this.overflow = overflow;
    }
    public void setBuffer(Integer buffer) {
        this.buffer = buffer;
    }
    public void setMaxAgeMs(Long maxAgeMs) {
        this.maxAgeMs = maxAgeMs;
    }

    
    
    @Override
    public boolean equals(Object other) {
        if (other instanceof MessageQueueConfigRecord) {
            MessageQueueConfigRecord t = (MessageQueueConfigRecord) other;
            return (
              Objects.equals(overflow, t.overflow) && 
              
              Objects.equals(buffer, t.buffer) && 
              
              Objects.equals(maxAgeMs, t.maxAgeMs)
              
            );
        };
        return false;
    }

    @Override
    public int hashCode() {
        return Objects.hash(overflow, buffer, maxAgeMs);
    }
}


