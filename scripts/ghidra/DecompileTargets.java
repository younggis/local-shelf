// Ghidra headless script: decompile the key_info code paths of Weixin.dll.
//
// Usage:
//   analyzeHeadless <proj> <name> -import Weixin.dll -noanalysis \
//       -scriptPath scripts/ghidra -postScript DecompileTargets.java
//
// The addresses come from rizin cross-reference analysis:
//   "LoginKeyInfoTable" refs: 0x18300dfc7, 0x18300eb00, 0x18300fe82
//   "key_info_data" ref:      0x180f9c604

import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.decompiler.DecompileResults;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.Instruction;

public class DecompileTargets extends GhidraScript {
    private static final long[] TARGETS = {
        0x18300dfc7L, 0x18300eb00L, 0x18300fe82L, 0x180f9c604L
    };

    private Function ensureFunction(Address address) throws Exception {
        Function existing = getFunctionAt(address);
        if (existing != null) {
            return existing;
        }
        // Disassemble a bounded window so the decompiler has instructions.
        Address start = address;
        for (int back = 0; back < 64; back++) {
            Address candidate = address.subtract(back);
            try {
                if (getInstructionAt(candidate) != null) {
                    start = candidate;
                    break;
                }
            } catch (Exception ignored) {
            }
        }
        disassemble(start);
        for (long delta = 0; delta < 0x200; delta++) {
            Address candidate = start.add(delta);
            Instruction instruction = getInstructionAt(candidate);
            if (instruction == null) {
                continue;
            }
            Function created = createFunction(candidate, null);
            if (created != null) {
                return created;
            }
        }
        return getFunctionContaining(address);
    }

    @Override
    public void run() throws Exception {
        DecompInterface decompiler = new DecompInterface();
        decompiler.openProgram(currentProgram);
        StringBuilder report = new StringBuilder();
        for (long target : TARGETS) {
            Address address = toAddr(target);
            report.append("\n===== target 0x").append(Long.toHexString(target)).append(" =====\n");
            Function function = ensureFunction(address);
            if (function == null) {
                report.append("no function found at this address\n");
                continue;
            }
            report.append("function: ").append(function.getName())
                  .append(" entry=").append(function.getEntryPoint()).append("\n");
            DecompileResults results = decompiler.decompileFunction(function, 120, monitor);
            if (!results.decompileCompleted()) {
                report.append("decompile failed: ").append(results.getErrorMessage()).append("\n");
                continue;
            }
            report.append(results.getDecompiledFunction().getC()).append("\n");
            // Report direct callees so the next pass can follow the chain.
            for (Function callee : function.getCalledFunctions(monitor)) {
                report.append("callee: ").append(callee.getName())
                      .append(" @ ").append(callee.getEntryPoint()).append("\n");
            }
        }
        String output = System.getProperty("user.home") + "/ghidra-decompile.txt";
        java.nio.file.Files.writeString(java.nio.file.Path.of(output), report.toString());
        println("decompiled output written to " + output);
        decompiler.dispose();
    }
}
