package PulseCoreModel {
    doc /* Fictional edge NPU compiler and runtime model used by schema 2.0 examples. */

    part def PulseCoreSystem;
    part def CompilerPipeline;
    part def PulseIRCore;
    part def OpRegistry;
    part def TargetOpRegistry;
    part def ArtifactContainer;
    part def TargetPluginSpi;

    requirement def ReqDynamicCompileAndCache;
    verification def VerPipelineAndIrGates;
}
