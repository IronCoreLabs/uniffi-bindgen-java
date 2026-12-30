/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

import uniffi.imported_types_lib.*;
import uniffi.imported_types_sublib.*;
import uniffi.uniffi_one_ns.*;
import uniffi.ext_types_custom.*;
import uniffi.custom_types.*;
import java.util.List;
import java.util.concurrent.ExecutionException;
import java.util.stream.Stream;

public class TestImportedTypes {
  public static void main(String[] args) throws Exception {
    // This has to stay the first call: nothing else may have loaded uniffi_one before a trait from
    // it, implemented in Java, is passed to this crate.
    assert ImportedTypesLib.invokeUniffiOneTrait(() -> "Hello from Java").equals("Hello from Java");

    var ct = ImportedTypesLib.getCombinedType(null);
    assert ct.uot().sval().equals("hello");
    assert ct.guid().equals(new Guid("a-guid"));
    assert ct.url().equals(new Url(new java.net.URL("http://example.com/")));

    var ct2 = ImportedTypesLib.getCombinedType(null);
    assert ct.equals(ct2);

    assert ImportedTypesLib.getObjectsType(null).maybeInterface() == null;
    assert ImportedTypesLib.getObjectsType(null).maybeTrait() == null;
    assert ImportedTypesLib.getUniffiOneTrait(null) == null;

    assert ImportedTypesSublib.getSubType(null).maybeInterface() == null;
    assert ImportedTypesSublib.getTraitImpl().hello().equals("sub-lib trait impl says hello");

    var url = new Url(new java.net.URL("http://example.com/"));
    assert ImportedTypesLib.getUrl(url).equals(url);
    assert ImportedTypesLib.getMaybeUrl(url).equals(url);
    assert ImportedTypesLib.getMaybeUrl(null) == null;
    assert ImportedTypesLib.getUrls(List.of(url)).equals(List.of(url));
    // List.of doesn't allow `null`, though `null` is allowed in `List` /shrug
    assert ImportedTypesLib.getMaybeUrls(Stream.of(url, null).toList()).equals(Stream.of(url, null).toList());

    assert ExtTypesCustom.getGuid(new Guid("guid")).equals(new Guid("guid"));
    assert ExtTypesCustom.getOuid(new Ouid("ouid")).equals(new Ouid("ouid"));
    // assert ImportedTypesLib.getImportedGuid(new Guid("guid")).equals(new Guid("guid"));
    assert ImportedTypesLib.getImportedOuid(new Ouid("ouid")).equals(new Ouid("ouid"));

    // Custom types over user-defined types: an object and a record.
    try (var inner = new InnerObject()) {
      assert ExtTypesCustom.getNestedObject(new NestedObject(inner)).value() != null;
    }
    var nestedRecord = new NestedRecord(new InnerRecord(7));
    assert ExtTypesCustom.getNestedRecord(nestedRecord).equals(nestedRecord);

    // Lifting a Guid argument can fail. The failure is the function's declared error when it is
    // one, and a panic otherwise.
    try {
      ExtTypesCustom.tryGetGuid(new Guid(""));
      assert false : "an empty Guid should be rejected";
    } catch (GuidException.TooShort e) {
      // Expected
    }
    for (var rejected : List.of("unexpected", "panic")) {
      try {
        ExtTypesCustom.tryGetGuid(new Guid(rejected));
        assert false : "Guid `" + rejected + "` should be rejected";
      } catch (uniffi.ext_types_custom.InternalException e) {
        // Expected
      }
    }
    try {
      ExtTypesCustom.getGuid(new Guid(""));
      assert false : "an empty Guid should be rejected";
    } catch (uniffi.ext_types_custom.InternalException e) {
      // Expected
    }

    var uot = new UniffiOneType("hello");
    assert ImportedTypesLib.getUniffiOneType(uot).equals(uot);
    assert ImportedTypesLib.getMaybeUniffiOneType(uot).equals(uot);
    assert ImportedTypesLib.getMaybeUniffiOneType(null) == null;
    assert ImportedTypesLib.getUniffiOneTypes(List.of(uot)).equals(List.of(uot));
    assert ImportedTypesLib.getMaybeUniffiOneTypes(Stream.of(uot, null).toList()).equals(Stream.of(uot, null).toList());

    var uopmt = new UniffiOneProcMacroType("hello from proc-macro world");
    assert ImportedTypesLib.getUniffiOneProcMacroType(uopmt).equals(uopmt);
    assert UniffiOneNs.getMyProcMacroType(uopmt).equals(uopmt);

    var uoe = UniffiOneEnum.ONE;
    assert ImportedTypesLib.getUniffiOneEnum(uoe).equals(uoe);
    assert ImportedTypesLib.getMaybeUniffiOneEnum(uoe).equals(uoe);
    assert ImportedTypesLib.getMaybeUniffiOneEnum(null) == null;
    assert ImportedTypesLib.getUniffiOneEnums(List.of(uoe)).equals(List.of(uoe));
    assert ImportedTypesLib.getMaybeUniffiOneEnums(Stream.of(uoe, null).toList()).equals(Stream.of(uoe, null).toList());

    assert ct.ecd().sval().equals("ecd");
    assert ct.ecnee() == ExternalCrateNonExhaustiveEnum.ONE;
    assert ct.ecei() == ExternalCrateEnumInterface.WHATEVER;
    assert ImportedTypesLib.getCombinedType(ct).equals(ct);
    assert ImportedTypesLib.getExternalCrateInterface("foo").value().equals("foo");

    // A remote trait: declared by a crate that doesn't use UniFFI, implemented in Rust only.
    var ect = ImportedTypesLib.getExternalCrateTrait();
    assert ect.hello().equals("external crate trait says hello");
    assert ImportedTypesLib.invokeExternalCrateTrait(ect).equals("external crate trait says hello");

    // Test external error types crossing crate boundaries (ExternalErrorHandler)

    // 1. Flat error from external crate
    try {
      ImportedTypesLib.throwUniffiOneError();
      assert false : "Should have thrown UniffiOneError";
    } catch (UniffiOneException.Oops e) {
      assert e.v1().equals("oh no") : "Wrong error value: " + e.v1();
    }

    // 2. Async version - error wrapped in ExecutionException
    try {
      ImportedTypesLib.throwUniffiOneErrorAsync().get();
      assert false : "Should have thrown UniffiOneError (async)";
    } catch (ExecutionException e) {
      assert e.getCause() instanceof UniffiOneException.Oops : "Wrong exception type: " + e.getCause().getClass();
      assert ((UniffiOneException.Oops) e.getCause()).v1().equals("oh no - async") : "Wrong error value";
    }

    // 3. Interface/object error from external crate
    try {
      ImportedTypesLib.throwUniffiOneErrorInterface();
      assert false : "Should have thrown UniffiOneErrorInterface";
    } catch (UniffiOneErrorInterface e) {
      assert e.message().equals("interface oops") : "Wrong error message: " + e.message();
    }

  }
}
