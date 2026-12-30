import java.net.MalformedURLException;
import java.net.URL;
import java.net.URI;
import java.net.URISyntaxException;
import java.time.Instant;

import customtypes.*;

public class TestCustomTypes {

  public static void main(String[] args) throws MalformedURLException, URISyntaxException {
    // Get the custom types and check their data
    CustomTypesDemo demo = CustomTypes.getCustomTypesDemo(null);
    // URL is customized on the bindings side
    assert demo.url().equals(new Url(new URI("http://example.com/").toURL()));
    // So is TimeIntervalMs, which is a number in Rust
    assert demo.timeIntervalMs().equals(new TimeIntervalMs(Instant.ofEpochMilli(456000L)));
    // Handle isn't, but because java doesn't have type aliases it's still wrapped.
    assert demo.handle().equals(new Handle(123L));

    // // Change some data and ensure that the round-trip works
    demo.setUrl(new Url(new URI("http://new.example.com/").toURL()));
    demo.setTimeIntervalMs(new TimeIntervalMs(Instant.ofEpochMilli(789000L)));
    demo.setHandle(new Handle(456L));
    assert demo.equals(CustomTypes.getCustomTypesDemo(demo));
  }
}
