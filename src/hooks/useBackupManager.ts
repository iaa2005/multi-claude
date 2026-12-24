import { useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { backupsApi } from "@/lib/api";

const BACKUP_LOCATIONS_KEY = ["backup-locations"];

export function useBackupManager() {
  const queryClient = useQueryClient();

  const {
    data: backups = [],
    isLoading,
    refetch,
  } = useQuery({
    queryKey: ["db-backups"],
    queryFn: () => backupsApi.listDbBackups(),
  });

  // Adding or deleting a database backup also changes the database row in the
  // "other backups" overview
  const refreshAll = async () => {
    await refetch();
    await queryClient.invalidateQueries({ queryKey: BACKUP_LOCATIONS_KEY });
  };

  const createMutation = useMutation({
    mutationFn: () => backupsApi.createDbBackup(),
    onSuccess: refreshAll,
  });

  const restoreMutation = useMutation({
    mutationFn: (filename: string) => backupsApi.restoreDbBackup(filename),
    onSuccess: async () => {
      // Invalidate all queries to refresh data from restored database
      await queryClient.invalidateQueries();
      // Refetch backup list
      await refetch();
    },
  });

  const renameMutation = useMutation({
    mutationFn: ({
      oldFilename,
      newName,
    }: {
      oldFilename: string;
      newName: string;
    }) => backupsApi.renameDbBackup(oldFilename, newName),
    onSuccess: () => refetch(),
  });

  const deleteMutation = useMutation({
    mutationFn: (filename: string) => backupsApi.deleteDbBackup(filename),
    onSuccess: refreshAll,
  });

  return {
    backups,
    isLoading,
    create: createMutation.mutateAsync,
    isCreating: createMutation.isPending,
    restore: restoreMutation.mutateAsync,
    isRestoring: restoreMutation.isPending,
    rename: renameMutation.mutateAsync,
    isRenaming: renameMutation.isPending,
    remove: deleteMutation.mutateAsync,
    isDeleting: deleteMutation.isPending,
  };
}

export function useBackupLocations() {
  const queryClient = useQueryClient();

  const query = useQuery({
    queryKey: BACKUP_LOCATIONS_KEY,
    queryFn: () => backupsApi.listBackupLocations(),
  });

  const deleteMutation = useMutation({
    mutationFn: (id: string) => backupsApi.deleteBackupLocation(id),
    onSuccess: async (_freed, id) => {
      await queryClient.invalidateQueries({ queryKey: BACKUP_LOCATIONS_KEY });
      // The backup list on the Skills page and the one deleted here are the
      // same directory
      if (id === "skills") {
        await queryClient.invalidateQueries({
          queryKey: ["skills", "backups"],
        });
      }
    },
  });

  return {
    locations: query.data ?? [],
    isLoading: query.isLoading,
    isError: query.isError,
    remove: deleteMutation.mutateAsync,
    isDeleting: deleteMutation.isPending,
  };
}
