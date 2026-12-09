/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

import java.util.concurrent.ConcurrentLinkedQueue;
import uniffi.call_status.*;

public class TestCallStatus {
    public static void main(String[] args) throws Exception {
        errorBuffersAreFreed();
        nestedFailuresStayWithTheirOwnCall();
        throwablesReachRustAsCallbackFailures();
    }

    static void expectRefused(String reason) throws Exception {
        try {
            CallStatus.refuse(reason);
        } catch (CallException.Refused e) {
            return;
        }
        throw new RuntimeException("refuse should have thrown");
    }

    static void expectRejected() throws Exception {
        try {
            CallStatus.reject();
        } catch (Rejection e) {
            e.close();
            return;
        }
        throw new RuntimeException("reject should have thrown");
    }

    static void errorBuffersAreFreed() throws Exception {
        String reason = "x".repeat(4096);
        for (int i = 0; i < 16; i++) {
            expectRefused(reason);
            expectRejected();
        }

        long before = CallStatus.liveBytes();
        for (int i = 0; i < 1_000; i++) {
            expectRefused(reason);
        }
        long held = CallStatus.liveBytes() - before;
        assert held < 10 * 4096 : "Rust still holds " + held + " bytes after 1000 refused calls";

        // An interface error crosses as a handle in a buffer of its own, 8 bytes a call.
        before = CallStatus.liveBytes();
        for (int i = 0; i < 10_000; i++) {
            expectRejected();
        }
        held = CallStatus.liveBytes() - before;
        assert held < 1_000 * 8 : "Rust still holds " + held + " bytes after 10000 rejected calls";
    }

    static class Reenterer implements Reentrant {
        @Override
        public int reenter(int depth) throws CallException {
            failWithBothErrorKinds();
            int result = depth == 0 ? 0 : CallStatus.callReentrant(this, depth - 1, false);
            failWithBothErrorKinds();
            return result;
        }

        // The Rejection stays open, leaving `reject` as the last Rust call this thread made.
        private static void failWithBothErrorKinds() {
            try {
                CallStatus.refuse("nested");
                throw new IllegalStateException("refuse should have thrown");
            } catch (CallException e) {
            }
            try {
                CallStatus.reject();
                throw new IllegalStateException("reject should have thrown");
            } catch (Rejection e) {
            }
        }
    }

    static void expectOuterFailure(Reenterer reenterer, int depth) throws Exception {
        try {
            CallStatus.callReentrant(reenterer, depth, true);
        } catch (CallException.Refused e) {
            assert e.reason().equals(Integer.toString(depth)) : "outer call reported " + e.reason();
            return;
        }
        throw new RuntimeException("the outer call should have failed");
    }

    static void nestedFailuresStayWithTheirOwnCall() throws Exception {
        Reenterer reenterer = new Reenterer();
        assert CallStatus.callReentrant(reenterer, 0, false) == 1;
        assert CallStatus.callReentrant(reenterer, 20, false) == 21;
        expectOuterFailure(reenterer, 5);
        assert CallStatus.callReentrant(reenterer, 3, false) == 4;

        ConcurrentLinkedQueue<Throwable> failures = new ConcurrentLinkedQueue<>();
        Thread[] threads = new Thread[8];
        for (int t = 0; t < threads.length; t++) {
            int offset = t;
            threads[t] = new Thread(() -> {
                try {
                    for (int i = 0; i < 200; i++) {
                        int depth = (offset + i) % 4;
                        if (i % 3 == 0) {
                            expectOuterFailure(reenterer, depth);
                        } else {
                            assert CallStatus.callReentrant(reenterer, depth, false) == depth + 1;
                        }
                    }
                } catch (Throwable e) {
                    failures.add(e);
                }
            });
            threads[t].start();
        }
        for (Thread thread : threads) {
            thread.join();
        }
        if (!failures.isEmpty()) {
            throw new AssertionError(failures.peek());
        }
    }

    static class NotAnException extends Error {
        NotAnException() {
            super("not an Exception");
        }
    }

    static class Thrower implements Unreliable {
        @Override
        public int checked() {
            throw new NotAnException();
        }

        @Override
        public int unchecked() {
            throw new NotAnException();
        }
    }

    static void throwablesReachRustAsCallbackFailures() throws Exception {
        Thrower thrower = new Thrower();

        boolean checkedFailed = false;
        try {
            CallStatus.callChecked(thrower);
        } catch (CallException.CallbackFailed e) {
            checkedFailed = true;
            assert e.reason().contains("not an Exception") : "reason was " + e.reason();
        }
        assert checkedFailed : "a throwable from a fallible callback should reach Rust as its error";

        // Rust panics when a callback without an error type fails.
        boolean uncheckedFailed = false;
        try {
            CallStatus.callUnchecked(thrower);
        } catch (InternalException e) {
            uncheckedFailed = true;
        }
        assert uncheckedFailed : "a throwable from an infallible callback should reach Rust as a panic";
    }
}
