/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

import java.nio.ByteBuffer;
// Named after the crate rather than `zero_copy`: uniffi_parse_rs does not read the namespace given
// to `setup_scaffolding!`.
import uniffi.uniffi_fixture_zero_copy.*;

public class TestRustSources {
    public static void main(String[] args) {
        ByteBuffer buf = ByteBuffer.allocateDirect(3);
        buf.put(new byte[]{1, 2, 3}).flip();

        assert UniffiFixtureZeroCopy.checksumBorrowed(buf) == 6 : "function call should reach the library";
        assert UniffiFixtureZeroCopy.checksumOwned(new byte[]{1, 2, 3}) == 6 : "RustBuffer arguments should lower";

        UniffiFixtureZeroCopy.incrementBytes(buf);
        try (Checksummer checksummer = new Checksummer()) {
            assert checksummer.checksumBorrowed(buf) == 9 : "object methods should reach the library";
        }
    }
}
