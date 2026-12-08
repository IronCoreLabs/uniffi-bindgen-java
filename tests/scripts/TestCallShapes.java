/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import uniffi.call_shapes.*;

public class TestCallShapes {
    public static void main(String[] args) throws Exception {
        recordWithUnitField();
        everyArgumentKindOnEveryReceiver();
        referencesToArcs();
        optionalCallbackInterface();
        asyncFallibleCallbackReturns();
    }

    static void recordWithUnitField() {
        RecWithUnitField rec = new RecWithUnitField(new UnitRec(), (byte) 42);
        assert CallShapes.roundtripRecWithUnitField(rec).equals(rec) : "the field after a unit record should survive";
    }

    interface DescribeCall {
        String call(byte number, byte numberRef, String string, String stringRef, ArgRec rec, ArgRec recRef,
                    ArgEnumNoData enumNoData, ArgEnumWithData enumWithData, ArgEnumWithData enumWithDataRef,
                    ArgInterface owned, ArgInterface borrowed);
    }

    static void checkDescribeCall(String receiver, DescribeCall describeCall) {
        try (ArgInterface owned = new ArgInterface(12); ArgInterface borrowed = new ArgInterface(13)) {
            String description = describeCall.call((byte) 2, (byte) 3, "four", "five",
                new ArgRec((byte) 6), new ArgRec((byte) 7), ArgEnumNoData.B,
                new ArgEnumWithData.A((byte) 8, (short) 9), new ArgEnumWithData.B("ten", 11), owned, borrowed);
            String expected = receiver + " 2 3 four five rec(6) rec(7) B A(8,9) B(ten,11) interface(12) interface(13)";
            assert description.equals(expected) : description;
        }
    }

    static void everyArgumentKindOnEveryReceiver() {
        checkDescribeCall("rec(1)", new ReceiverRec((byte) 1)::describeCall);
        checkDescribeCall("enum_no_data(B)", ReceiverEnumNoData.B::describeCall);
        checkDescribeCall("enum_with_data(A(1))", new ReceiverEnumWithData.A((byte) 1)::describeCall);
        checkDescribeCall("enum_with_data(B(one))", new ReceiverEnumWithData.B("one")::describeCall);
        try (ReceiverInterface receiver = new ReceiverInterface((byte) 1)) {
            checkDescribeCall("interface(1)", receiver::describeCall);
        }
    }

    static void referencesToArcs() {
        try (ArgInterface lent = new ArgInterface(21)) {
            assert CallShapes.valueOfRefArc(lent) == 21 : "&Arc<T> should reach the object";
            assert lent.getValue() == 21 : "the object should stay usable after being lent";
        }
        assert CallShapes.tripleWithRefArc(CallShapes.makeTripler(), 10) == 30 : "&Arc<dyn Trait> with a Rust implementation";
        assert CallShapes.tripleWithRefArc(a -> a * 3 + 1, 10) == 31 : "&Arc<dyn Trait> with a Java implementation";
    }

    static void optionalCallbackInterface() {
        assert CallShapes.optionalCallbackValue(null) == null : "no callback should give no value";
        assert CallShapes.optionalCallbackValue(() -> 43) == 43 : "a present callback should be called";
    }

    static class Fallible implements AsyncFallible {
        private static <T> CompletableFuture<T> outcome(boolean fail, T value) {
            return fail
                ? CompletableFuture.failedFuture(new ShapeException.Failed())
                : CompletableFuture.completedFuture(value);
        }

        @Override
        public CompletableFuture<Long> getU64(boolean fail) {
            return outcome(fail, 42L);
        }

        @Override
        public CompletableFuture<Boolean> getBool(boolean fail) {
            return outcome(fail, true);
        }

        @Override
        public CompletableFuture<String> getString(boolean fail) {
            return outcome(fail, "hello");
        }

        @Override
        public CompletableFuture<String> getOptionalString(boolean fail) {
            return outcome(fail, null);
        }
    }

    static void expectFailed(CompletableFuture<?> future) throws Exception {
        try {
            future.get();
        } catch (ExecutionException e) {
            assert e.getCause() instanceof ShapeException.Failed : "the callback's error arrived as " + e.getCause();
            return;
        }
        throw new RuntimeException("the callback's error should reach the caller");
    }

    static void asyncFallibleCallbackReturns() throws Exception {
        Fallible callback = new Fallible();
        assert CallShapes.asyncFallibleU64(callback, false).get() == 42L : "u64 return";
        assert CallShapes.asyncFallibleBool(callback, false).get() : "bool return";
        assert CallShapes.asyncFallibleString(callback, false).get().equals("hello") : "string return";
        assert CallShapes.asyncFallibleOptionalString(callback, false).get() == null : "optional string return";

        expectFailed(CallShapes.asyncFallibleU64(callback, true));
        expectFailed(CallShapes.asyncFallibleBool(callback, true));
        expectFailed(CallShapes.asyncFallibleString(callback, true));
        expectFailed(CallShapes.asyncFallibleOptionalString(callback, true));
    }
}
