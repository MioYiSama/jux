package demo;

import lombok.Builder;
import lombok.Data;
import lombok.extern.slf4j.Slf4j;
import org.springframework.stereotype.Component;

/// 中文 🚀 {@link Service}
@Component
@Data
@Builder
@Slf4j
class Service {
    private String mName;
    private boolean mActive;

    String describe() {
        logger.info("read");
        return getName();
    }
}
